//! The prover: a specification, its Lean module, a claim and a case in; a
//! proof script out.
//!
//! ```
//! use legalis_core::formal::lean::{emit, LeanOptions};
//! use legalis_core::formal::proof::{ProofOptions, Prover};
//! use legalis_core::formal::{from_context, lower, Statement, StatuteRef};
//! use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
//! use std::collections::HashMap;
//!
//! let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//! let lowered = lower(std::slice::from_ref(&statute)).unwrap();
//! let module = emit(lowered.spec(), &LeanOptions::new()).unwrap();
//! let prover = Prover::new(lowered.spec(), &module).unwrap();
//! let can_apply = Statement::CanApply { statute: StatuteRef::of(&statute).unwrap() };
//! let claim = prover.claim(&can_apply).unwrap();
//!
//! let case = |age: &str| {
//!     let attributes = HashMap::from([("age".to_string(), age.to_string())]);
//!     from_context(lowered.spec(), &AttributeBasedContext::new(attributes)).unwrap()
//! };
//! // An adult shows that the statute can apply ...
//! let script = prover.prove(&claim, &case("30"), &ProofOptions::new()).unwrap();
//! assert_eq!(
//!     script.instance().unwrap().statement(),
//!     "((Nat.blt 4294967295 30 = false) ∧ (Legalis.Spec.s_vote.domain True 30) ∧ \
//!      (Legalis.Spec.s_vote.applies True 30))"
//! );
//! assert_eq!(
//!     script.existential().unwrap().proof(),
//!     "⟨True, 30, Legalis.Spec.t_claim⟩"
//! );
//! // ... a child does not, and no script is written.
//! assert!(prover.prove(&claim, &case("12"), &ProofOptions::new()).is_err());
//! ```

use std::collections::BTreeMap;

use super::claim::{self, Claim, ClaimNode, Proposition};
use super::error::ProofError;
use super::goal::{Arena, Definition, Goals, Node, Test};
use super::script::{Closing, ProofOptions, ProofScript, Role, Theorem};
use super::term::{Builder, Inputs, Limits};
use crate::formal::lean::{LeanDefinition, LeanModule, LeanSort, screen};
use crate::formal::{
    Assignment, FactId, FormalError, FormalSpec, Formula, FormulaId, Int, Rel, Statement,
};

/// Writes proof scripts for claims about one specification and the Lean
/// module emitted from it.
///
/// Building a prover reads every definition of the module once and checks
/// that its body is what the specification gives
/// ([`ProofError::ModuleMismatch`] otherwise); after that each claim costs
/// one pass over the definitions it uses.
#[derive(Debug, Clone)]
pub struct Prover<'a> {
    spec: &'a FormalSpec,
    module: &'a LeanModule,
    arena: Arena,
    definitions: Vec<Definition<'a>>,
    by_name: BTreeMap<&'a str, usize>,
}

fn mismatch(definition: &str, detail: impl Into<String>) -> ProofError {
    ProofError::ModuleMismatch {
        definition: definition.to_string(),
        detail: detail.into(),
    }
}

fn malformed(detail: &str) -> ProofError {
    ProofError::Formal(FormalError::Malformed {
        detail: detail.to_string(),
    })
}

fn operands(node: &Formula) -> &[FormulaId] {
    match node {
        Formula::Not(a) => std::slice::from_ref(a),
        Formula::And(v) | Formula::Or(v) => v,
        _ => &[],
    }
}

fn is_atom(node: &Formula) -> bool {
    matches!(node, Formula::Linear { .. } | Formula::IsSymbol { .. })
}

/// At most `max` characters of `text`, for a diagnostic.
fn shortened(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push_str(" ...");
        out
    }
}

/// A numeric atom as the emitter writes it (`positive` false: its
/// negation, written as the comparison with the other Boolean). A natural
/// number is never below a negative bound: that atom is a constant.
fn atom(module: &LeanModule, node: &Formula, positive: bool) -> Result<Node, ProofError> {
    let offset = |fact: FactId| -> Result<i128, ProofError> {
        module
            .binder(fact)
            .filter(|b| b.sort() == LeanSort::Nat)
            .map(|b| b.offset().get())
            .ok_or_else(|| {
                mismatch(
                    module.namespace(),
                    format!("fact #{} has no binder of sort Nat", fact.index()),
                )
            })
    };
    let outside = || {
        mismatch(
            module.namespace(),
            "an atom the Lean Core profile cannot hold",
        )
    };
    match node {
        Formula::Linear { terms, rel, bound } => {
            let [(fact, coefficient)] = terms.as_slice() else {
                return Err(outside());
            };
            if *coefficient != Int::new(1) {
                return Err(outside());
            }
            let shifted = bound
                .get()
                .checked_sub(offset(*fact)?)
                .ok_or_else(outside)?;
            if shifted < 0 {
                return Ok(Node::Const(!positive));
            }
            let numeral = u64::try_from(shifted).map_err(|_| outside())?;
            Ok(match rel {
                // x <= k  <=>  (k < x) = false
                Rel::Le => Node::Atom {
                    test: Test::Blt,
                    fact: *fact,
                    numeral,
                    rhs: !positive,
                },
                Rel::Eq => Node::Atom {
                    test: Test::Beq,
                    fact: *fact,
                    numeral,
                    rhs: positive,
                },
            })
        }
        Formula::IsSymbol { fact, code } => {
            offset(*fact)?;
            Ok(Node::Atom {
                test: Test::Beq,
                fact: *fact,
                numeral: u64::from(*code),
                rhs: positive,
            })
        }
        _ => Err(outside()),
    }
}

/// The body of every definition as the module has it, by its fully
/// qualified name. The emitter writes `def name binders : Prop :=` and the
/// body on the next line; comment text cannot hold a line break.
fn bodies(module: &LeanModule) -> BTreeMap<String, &str> {
    let mut out = BTreeMap::new();
    let mut scope: Vec<&str> = Vec::new();
    let mut lines = module.text().lines();
    let mut header = true;
    while let Some(line) = lines.next() {
        if header {
            header = line != "-/";
        } else if let Some(namespace) = line.strip_prefix("namespace ") {
            scope.push(namespace.trim());
        } else if line.starts_with("end ") {
            scope.pop();
        } else if let Some(rest) = line.strip_prefix("def ") {
            let local = rest.split(' ').next().unwrap_or_default();
            let body = lines.next().unwrap_or_default().trim();
            out.insert(format!("{}.{local}", scope.join(".")), body);
        }
    }
    out
}

/// The first theorem past a limit, as an error.
fn oversize<'t>(theorems: impl Iterator<Item = &'t Theorem>, limits: Limits) -> Option<ProofError> {
    for theorem in theorems {
        let m = theorem.measure();
        let exceeded = |what: &str, found: u64, limit: u64| ProofError::LimitExceeded {
            theorem: theorem.qualified_name().to_string(),
            what: what.to_string(),
            found,
            limit,
        };
        if m.ops > limits.ops {
            return Some(exceeded("its operators", m.ops, limits.ops));
        }
        if m.depth > limits.depth {
            return Some(exceeded("its bracket nesting", m.depth, limits.depth));
        }
    }
    None
}

impl<'a> Prover<'a> {
    /// A prover for `spec` and the module emitted from it.
    ///
    /// # Errors
    ///
    /// [`ProofError::ModuleMismatch`] when a definition of `module` is not
    /// what the emitter writes for `spec`; [`ProofError::Formal`] when the
    /// specification is not well formed.
    pub fn new(spec: &'a FormalSpec, module: &'a LeanModule) -> Result<Self, ProofError> {
        let nodes = spec.formulas().nodes();
        let n = nodes.len();
        let stray = |d: &LeanDefinition| {
            mismatch(
                d.name(),
                "it refers to a formula the specification does not have",
            )
        };
        let forward = || malformed("a formula refers forward or out of range");

        // The shared nodes that have a definition of their own.
        let mut shared: BTreeMap<usize, &'a LeanDefinition> = BTreeMap::new();
        for d in module.auxiliaries() {
            match d.formulas() {
                [f] if f.index() < n => {
                    shared.insert(f.index(), d);
                }
                _ => return Err(stray(d)),
            }
        }
        // The formulas some definition is written from.
        let mut needed = vec![false; n];
        for (index, d) in &shared {
            *needed.get_mut(*index).ok_or_else(|| stray(d))? = true;
        }
        for statute in module.statutes() {
            for d in statute.definitions() {
                for f in d.formulas() {
                    *needed.get_mut(f.index()).ok_or_else(|| stray(d))? = true;
                }
            }
        }
        for i in (0..n).rev() {
            if !needed.get(i).copied().unwrap_or(false) {
                continue;
            }
            for c in operands(nodes.get(i).ok_or_else(forward)?) {
                if c.index() >= i {
                    return Err(forward());
                }
                if let Some(slot) = needed.get_mut(c.index()) {
                    *slot = true;
                }
            }
        }

        // One goal per formula, written in place; a shared formula is
        // referred to through its definition everywhere else.
        let mut goals = Goals::new();
        let mut inline: Vec<Option<usize>> = vec![None; n];
        let mut reference: Vec<Option<usize>> = vec![None; n];
        let mut definitions: Vec<Definition<'a>> = Vec::new();
        for i in 0..n {
            if !needed.get(i).copied().unwrap_or(false) {
                continue;
            }
            let node = nodes.get(i).ok_or_else(forward)?;
            let operand = |c: &FormulaId| -> Result<usize, ProofError> {
                reference
                    .get(c.index())
                    .copied()
                    .flatten()
                    .or_else(|| inline.get(c.index()).copied().flatten())
                    .ok_or_else(forward)
            };
            let goal = match node {
                Formula::True => goals.push(Node::Const(true))?,
                Formula::False => goals.push(Node::Const(false))?,
                Formula::Prop(fact) => {
                    if module.binder(*fact).map(|b| b.sort()) != Some(LeanSort::Prop) {
                        return Err(mismatch(
                            module.namespace(),
                            format!("fact #{} has no binder of sort Prop", fact.index()),
                        ));
                    }
                    goals.push(Node::Fact(*fact))?
                }
                Formula::Linear { .. } | Formula::IsSymbol { .. } => {
                    goals.push(atom(module, node, true)?)?
                }
                Formula::Not(a) => {
                    let inner = nodes.get(a.index()).ok_or_else(forward)?;
                    if is_atom(inner) {
                        goals.push(atom(module, inner, false)?)?
                    } else {
                        let a = operand(a)?;
                        goals.push(Node::Not(a))?
                    }
                }
                Formula::And(items) | Formula::Or(items) => {
                    let items = items.iter().map(operand).collect::<Result<Vec<_>, _>>()?;
                    goals.chain(&items, matches!(node, Formula::And(_)))?
                }
            };
            if let Some(slot) = inline.get_mut(i) {
                *slot = Some(goal);
            }
            if let Some(d) = shared.get(&i) {
                let app = goals.push(Node::App {
                    definition: definitions.len(),
                    args: !d.binders().is_empty(),
                })?;
                definitions.push(Definition {
                    name: d.name(),
                    binders: d.binders(),
                    formulas: d.formulas(),
                    root: goal,
                    app,
                });
                if let Some(slot) = reference.get_mut(i) {
                    *slot = Some(app);
                }
            }
        }
        for statute in module.statutes() {
            for d in statute.definitions() {
                let operand = |c: &FormulaId| -> Result<usize, ProofError> {
                    reference
                        .get(c.index())
                        .copied()
                        .flatten()
                        .or_else(|| inline.get(c.index()).copied().flatten())
                        .ok_or_else(|| stray(d))
                };
                let root = match d.formulas() {
                    [] => goals.push(Node::Const(true))?,
                    [f] => operand(f)?,
                    many => {
                        let items = many.iter().map(operand).collect::<Result<Vec<_>, _>>()?;
                        goals.chain(&items, true)?
                    }
                };
                let app = goals.push(Node::App {
                    definition: definitions.len(),
                    args: !d.binders().is_empty(),
                })?;
                definitions.push(Definition {
                    name: d.name(),
                    binders: d.binders(),
                    formulas: d.formulas(),
                    root,
                    app,
                });
            }
        }

        // The module must say what these goals say, word for word.
        let written = bodies(module);
        let binder = |fact: FactId| module.binder(fact).map(|b| b.name());
        let mut by_name = BTreeMap::new();
        for (index, d) in definitions.iter().enumerate() {
            let mut text = String::new();
            goals.write(d.root, &definitions, &binder, &mut text)?;
            match written.get(d.name) {
                Some(body) if *body == text => {}
                Some(body) => {
                    return Err(mismatch(
                        d.name,
                        format!(
                            "the module has `{}`, the specification gives `{}`",
                            shortened(body, 120),
                            shortened(&text, 120)
                        ),
                    ));
                }
                None => return Err(mismatch(d.name, "the module text has no such definition")),
            }
            if by_name.insert(d.name, index).is_some() {
                return Err(mismatch(
                    d.name,
                    "the module has two definitions of this name",
                ));
            }
        }
        Ok(Self {
            spec,
            module,
            arena: goals.into_arena(),
            definitions,
            by_name,
        })
    }

    /// The specification.
    #[must_use]
    pub fn spec(&self) -> &'a FormalSpec {
        self.spec
    }

    /// The module.
    #[must_use]
    pub fn module(&self) -> &'a LeanModule {
        self.module
    }

    /// What `statement` claims, as a Lean proposition over the definitions
    /// of the module. The statutes are found by id and content digest.
    ///
    /// # Errors
    ///
    /// [`ProofError::Unbound`] when the statement names something the
    /// specification does not have, [`ProofError::EffectsNotOpposite`] for
    /// an overlap of statutes whose effects are not opposite,
    /// [`ProofError::CannotCertify`] when the range of a fact has no
    /// numeral.
    pub fn claim(&self, statement: &Statement) -> Result<Claim, ProofError> {
        let (universal, body) = claim::of_statement(self.spec, statement)?;
        claim::build(
            self.spec,
            self.module,
            Some(statement.clone()),
            universal,
            &body,
        )
    }

    /// The claim "in some case, `proposition`".
    ///
    /// # Errors
    ///
    /// As for [`Prover::claim`].
    pub fn claim_some_case(&self, proposition: &Proposition) -> Result<Claim, ProofError> {
        claim::build(self.spec, self.module, None, false, proposition)
    }

    /// The proof script that `case` shows `claim`.
    ///
    /// The generator first evaluates the claim on the case itself and
    /// writes nothing when it is false. That evaluation is a courtesy, not
    /// the check: the script still has to pass the kernel.
    ///
    /// # Errors
    ///
    /// [`ProofError::NotShown`] when the case does not satisfy the claim
    /// (a value outside the range of its fact, a domain formula violated,
    /// or the proposition false); [`ProofError::WrongRoute`] for a claim
    /// about every case; [`ProofError::Lean`] or [`ProofError::Formal`]
    /// when the case is not a complete assignment of the right sorts;
    /// [`ProofError::Disagreement`] when a definition and its formula
    /// differ on the case; [`ProofError::LimitExceeded`] when a theorem
    /// cannot be brought under the limits by splitting.
    pub fn prove(
        &self,
        claim: &Claim,
        case: &Assignment,
        options: &ProofOptions,
    ) -> Result<ProofScript, ProofError> {
        self.script(claim, case, case, true, options)
    }

    /// The script a generator would write for `case` if it believed that
    /// the facts were as in `belief`: every statement and every literal
    /// comes from `case`, every decision of the term builder (which
    /// disjunct is true, which conjunct is false, which way a comparison
    /// goes) from `belief`. With `belief` equal to `case` this is
    /// [`Prover::prove`] without its own evaluation.
    ///
    /// It exists to test the checker: a script made from a wrong belief
    /// must be rejected. Like every script, its result proves nothing
    /// until a kernel has accepted it.
    ///
    /// # Errors
    ///
    /// As for [`Prover::prove`], with [`ProofError::NotShown`] when
    /// `belief` itself does not satisfy the claim.
    pub fn prove_unchecked(
        &self,
        claim: &Claim,
        case: &Assignment,
        belief: &Assignment,
        options: &ProofOptions,
    ) -> Result<ProofScript, ProofError> {
        self.script(claim, case, belief, false, options)
    }

    /// The proof script of a claim about every case, without a case.
    ///
    /// This route proves only what holds by identity: a bi-implication
    /// between two definitions written from the same formula (the same
    /// normal form of the specification), and "never applies" for a
    /// definition that is the constant `False`. Everything else is
    /// [`ProofError::NotEstablished`]: not proved, not refuted, a question
    /// for a solver.
    ///
    /// A theorem about every case is about the formal reading, and that
    /// reading is exact only inside its assumptions: when
    /// [`Claim::holds_only_modulo`] is true (abstractions or assumptions,
    /// see [`Claim::modulo`]), a proof the kernel accepts holds only under
    /// them, and a case outside them may contradict it.
    ///
    /// # Errors
    ///
    /// [`ProofError::NotEstablished`]; [`ProofError::WrongRoute`] for a
    /// claim about some case; [`ProofError::LimitExceeded`].
    pub fn prove_every_case(
        &self,
        claim: &Claim,
        options: &ProofOptions,
    ) -> Result<ProofScript, ProofError> {
        if !claim.is_universal() {
            return Err(ProofError::WrongRoute {
                detail: "a claim about some case needs a case: use prove".to_string(),
            });
        }
        self.own(claim)?;
        let nodes = claim.nodes();
        let definition = |i: usize| match nodes.get(i) {
            Some(ClaimNode::Apply { definition, .. }) => self
                .by_name
                .get(definition.as_str())
                .and_then(|d| self.definitions.get(*d)),
            _ => None,
        };
        let is_false = |d: &Definition<'_>| match d.formulas {
            [f] => matches!(self.spec.formulas().node(*f), Some(Formula::False)),
            _ => false,
        };
        // A term for each node, or why this route has none.
        let mut terms: Vec<Result<String, String>> = Vec::with_capacity(nodes.len());
        for node in nodes {
            let term = match node {
                ClaimNode::Iff(a, b) => match (definition(*a), definition(*b)) {
                    (Some(x), Some(y)) if x.formulas == y.formulas => {
                        Ok("⟨fun h1 => h1, fun h2 => h2⟩".to_string())
                    }
                    (Some(x), Some(y)) => Err(format!(
                        "{} and {} are not written from the same formula",
                        x.name, y.name
                    )),
                    _ => Err("a bi-implication between compound propositions".to_string()),
                },
                ClaimNode::Not(a) => match definition(*a) {
                    Some(x) if is_false(x) => Ok("fun h1 => h1".to_string()),
                    Some(x) => Err(format!("{} is not the constant False", x.name)),
                    None => Err("the negation of a compound proposition".to_string()),
                },
                ClaimNode::All(parts) => {
                    let mut fields = Vec::with_capacity(parts.len());
                    let mut failed = None;
                    for p in parts {
                        match terms.get(*p) {
                            Some(Ok(t)) => fields.push(t.clone()),
                            Some(Err(e)) => {
                                failed = Some(e.clone());
                                break;
                            }
                            None => {
                                failed = Some("a part that is not before the whole".to_string());
                                break;
                            }
                        }
                    }
                    match failed {
                        Some(e) => Err(e),
                        None => Ok(format!("⟨{}⟩", fields.join(", "))),
                    }
                }
                _ => Err("this route proves a claim about every case only by identity".to_string()),
            };
            terms.push(term);
        }
        let root = claim.conjuncts().first().copied().unwrap_or_default();
        let body = match terms.into_iter().nth(root) {
            Some(Ok(term)) => term,
            Some(Err(detail)) => return Err(ProofError::NotEstablished { detail }),
            None => return Err(malformed("a claim without a proposition")),
        };
        let names: Vec<&str> = claim.binders().iter().map(|b| b.name()).collect();
        let proof = if names.is_empty() {
            body
        } else if let Some(rest) = body.strip_prefix("fun ") {
            format!("fun {} {rest}", names.join(" "))
        } else {
            format!("fun {} => {body}", names.join(" "))
        };
        let main = Theorem::new(
            self.module.namespace(),
            format!("t_{}", options.label()),
            claim.closed_statement().to_string(),
            proof,
            Role::Universal,
        );
        if let Some(error) = oversize(std::iter::once(&main), Self::limits(options)) {
            return Err(error);
        }
        self.finish(claim, Vec::new(), main, false, None, options)
    }

    fn limits(options: &ProofOptions) -> Limits {
        Limits {
            ops: options.limits().max_operators() as u64,
            depth: options.limits().max_nesting() as u64,
        }
    }

    /// The claim must be one for this module.
    fn own(&self, claim: &Claim) -> Result<(), ProofError> {
        if claim.namespace() == self.module.namespace() {
            Ok(())
        } else {
            Err(ProofError::Unbound {
                detail: format!(
                    "the claim is written for namespace {}, the module is {}",
                    claim.namespace(),
                    self.module.namespace()
                ),
            })
        }
    }

    /// The goals of `claim` over the goals of the definitions: all goals,
    /// the goal of the whole statement, and the goals of its conjuncts.
    fn goals_of(&self, claim: &Claim) -> Result<(Goals<'_>, usize, Vec<usize>), ProofError> {
        let mut goals = Goals::over(&self.arena);
        let mut map: Vec<usize> = Vec::with_capacity(claim.nodes().len());
        let at = |map: &[usize], i: usize| {
            map.get(i)
                .copied()
                .ok_or_else(|| malformed("a claim refers to a node that is not before it"))
        };
        for node in claim.nodes() {
            let goal = match node {
                ClaimNode::Range { fact, upper } => goals.push(Node::Atom {
                    test: Test::Blt,
                    fact: *fact,
                    numeral: *upper,
                    rhs: false,
                })?,
                ClaimNode::Apply { definition, .. } => self
                    .by_name
                    .get(definition.as_str())
                    .and_then(|d| self.definitions.get(*d))
                    .map(|d| d.app)
                    .ok_or_else(|| ProofError::Unbound {
                        detail: format!("the module has no definition {definition}"),
                    })?,
                ClaimNode::Not(a) => {
                    let a = at(&map, *a)?;
                    goals.push(Node::Not(a))?
                }
                ClaimNode::All(parts) | ClaimNode::Any(parts) => {
                    let items = parts
                        .iter()
                        .map(|p| at(&map, *p))
                        .collect::<Result<Vec<_>, _>>()?;
                    goals.chain(&items, matches!(node, ClaimNode::All(_)))?
                }
                ClaimNode::Implies(a, b) => {
                    let (a, b) = (at(&map, *a)?, at(&map, *b)?);
                    goals.push(Node::Implies(a, b))?
                }
                ClaimNode::Iff(a, b) => {
                    let (a, b) = (at(&map, *a)?, at(&map, *b)?);
                    goals.push(Node::Iff(a, b))?
                }
            };
            map.push(goal);
        }
        let conjuncts = claim
            .conjuncts()
            .iter()
            .map(|c| at(&map, *c))
            .collect::<Result<Vec<_>, _>>()?;
        let root = goals.chain(&conjuncts, true)?;
        Ok((goals, root, conjuncts))
    }

    /// The goals `root` depends on, through operands and through the
    /// bodies of definitions. Iterative.
    fn needed(&self, goals: &Goals<'_>, root: usize) -> Result<Vec<bool>, ProofError> {
        let lost = || malformed("a goal out of range");
        let mut needed = vec![false; goals.len()];
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            let slot = needed.get_mut(i).ok_or_else(lost)?;
            if *slot {
                continue;
            }
            *slot = true;
            match goals.node(i).ok_or_else(lost)? {
                Node::Const(_) | Node::Fact(_) | Node::Atom { .. } => {}
                Node::Not(a) => stack.push(*a),
                Node::And { left, right, .. } | Node::Or { left, right, .. } => {
                    stack.push(*left);
                    stack.push(*right);
                }
                Node::Implies(a, b) | Node::Iff(a, b) => {
                    stack.push(*a);
                    stack.push(*b);
                }
                Node::App { definition, .. } => {
                    stack.push(self.definitions.get(*definition).ok_or_else(lost)?.root);
                }
            }
        }
        Ok(needed)
    }

    /// The value of every needed goal when the facts are as in `belief`,
    /// computed on the Lean reading: `Nat.blt` and `Nat.beq` on the
    /// shifted numbers.
    fn truths(
        &self,
        goals: &Goals<'_>,
        needed: &[bool],
        belief: &Assignment,
    ) -> Result<Vec<bool>, ProofError> {
        let lost = || malformed("a goal out of range");
        let bad = |fact: FactId| {
            ProofError::Formal(FormalError::BadAssignment {
                detail: format!("no value of the right sort for fact #{}", fact.index()),
            })
        };
        let mut truth = vec![false; goals.len()];
        for i in 0..goals.len() {
            if !needed.get(i).copied().unwrap_or(false) {
                continue;
            }
            let of = |j: usize| truth.get(j).copied().ok_or_else(lost);
            let value = match goals.node(i).ok_or_else(lost)? {
                Node::Const(value) => *value,
                Node::Fact(fact) => belief.bool(*fact).ok_or_else(|| bad(*fact))?,
                Node::Atom {
                    test,
                    fact,
                    numeral,
                    rhs,
                } => {
                    let offset = self
                        .module
                        .binder(*fact)
                        .map(|b| b.offset().get())
                        .ok_or_else(|| bad(*fact))?;
                    let x = belief
                        .int(*fact)
                        .and_then(|v| v.checked_sub(offset))
                        .ok_or_else(|| bad(*fact))?;
                    let k = i128::from(*numeral);
                    let answer = match test {
                        Test::Blt => k < x,
                        Test::Beq => x == k,
                    };
                    answer == *rhs
                }
                Node::Not(a) => !of(*a)?,
                Node::And { left, right, .. } => of(*left)? && of(*right)?,
                Node::Or { left, right, .. } => of(*left)? || of(*right)?,
                Node::Implies(a, b) => !of(*a)? || of(*b)?,
                Node::Iff(a, b) => of(*a)? == of(*b)?,
                Node::App { definition, .. } => {
                    of(self.definitions.get(*definition).ok_or_else(lost)?.root)?
                }
            };
            if let Some(slot) = truth.get_mut(i) {
                *slot = value;
            }
        }
        Ok(truth)
    }

    /// Every definition the claim uses must have, on `case`, the value of
    /// the formulas it was printed from.
    fn agree(&self, needed: &[bool], truth: &[bool], case: &Assignment) -> Result<(), ProofError> {
        let values = self.spec.formulas().evaluate(case)?;
        for d in &self.definitions {
            if !needed.get(d.app).copied().unwrap_or(false) {
                continue;
            }
            let mut expected = true;
            for f in d.formulas {
                expected &= values
                    .get(f.index())
                    .copied()
                    .ok_or_else(|| malformed("a definition of a formula out of range"))?;
            }
            if truth.get(d.root).copied() != Some(expected) {
                return Err(ProofError::Disagreement {
                    definition: d.name.to_string(),
                });
            }
        }
        Ok(())
    }

    fn script(
        &self,
        claim: &Claim,
        case: &Assignment,
        belief: &Assignment,
        checked: bool,
        options: &ProofOptions,
    ) -> Result<ProofScript, ProofError> {
        if claim.is_universal() {
            return Err(ProofError::WrongRoute {
                detail: "a claim about every case is proved without a case: use prove_every_case"
                    .to_string(),
            });
        }
        self.own(claim)?;
        let witness = claim.witness(case)?;
        let position: BTreeMap<FactId, usize> = claim
            .binders()
            .iter()
            .enumerate()
            .map(|(i, b)| (b.fact(), i))
            .collect();
        let literal = |fact: FactId| {
            position
                .get(&fact)
                .and_then(|i| witness.get(*i))
                .map(String::as_str)
        };
        let (goals, root, conjuncts) = self.goals_of(claim)?;
        let needed = self.needed(&goals, root)?;
        let truth = self.truths(&goals, &needed, belief)?;
        if checked {
            self.agree(&needed, &truth, case)?;
        }
        if !truth.get(root).copied().unwrap_or(false) {
            let mut detail = "the statement is false on the case".to_string();
            for c in &conjuncts {
                if !truth.get(*c).copied().unwrap_or(true) {
                    let mut text = String::new();
                    goals.write(*c, &self.definitions, &literal, &mut text)?;
                    detail = format!("{} is false", shortened(&text, 240));
                    break;
                }
            }
            return Err(ProofError::NotShown { detail });
        }
        let statement = claim.instance_statement(case)?;
        let limits = Self::limits(options);
        let input = Inputs {
            goals: &goals,
            definitions: &self.definitions,
            truth: &truth,
            needed: &needed,
            literal: &literal,
            namespace: self.module.namespace(),
            label: options.label(),
            limits,
        };
        // First whole; when a theorem passes a limit, once more with the
        // large parts in lemmas of their own.
        let mut refused = None;
        for split in [false, true] {
            let (lemmas, proof) = Builder::new(&input, split).run(root)?;
            let main = Theorem::new(
                self.module.namespace(),
                format!("t_{}", options.label()),
                statement.clone(),
                proof,
                Role::Instance,
            );
            match oversize(lemmas.iter().chain(std::iter::once(&main)), limits) {
                None => return self.finish(claim, lemmas, main, split, Some(&witness), options),
                Some(error) => refused = Some(error),
            }
        }
        Err(refused.unwrap_or_else(|| malformed("no script was built")))
    }

    /// Closes the script: the existential theorem when it is wanted and
    /// fits, the size of the whole source, the lexical screen.
    fn finish(
        &self,
        claim: &Claim,
        lemmas: Vec<Theorem>,
        main: Theorem,
        split: bool,
        witness: Option<&[String]>,
        options: &ProofOptions,
    ) -> Result<ProofScript, ProofError> {
        let namespace = self.module.namespace();
        let (existential, closing) = match witness {
            None => (None, Closing::Universal),
            Some([]) => (None, Closing::NotNeeded),
            Some(terms) if terms.len() > options.existential_binders() => (
                None,
                Closing::Omitted {
                    binders: terms.len(),
                    limit: options.existential_binders(),
                },
            ),
            Some(terms) => {
                let theorem = Theorem::new(
                    namespace,
                    format!("t_{}_exists", options.label()),
                    claim.closed_statement().to_string(),
                    format!("⟨{}, {}⟩", terms.join(", "), main.qualified_name()),
                    Role::Existential,
                );
                if oversize(std::iter::once(&theorem), Self::limits(options)).is_some() {
                    (None, Closing::TooLarge)
                } else {
                    (Some(theorem), Closing::Stated)
                }
            }
        };
        let script = ProofScript {
            lemmas,
            main,
            existential,
            closing,
            split,
            abstractions: claim.abstractions().to_vec(),
            assumptions: claim.assumptions().to_vec(),
        };
        let text = script.text();
        // The module, the theorems and the two namespace lines around them.
        let source = self.module.text().len() + text.len() + 2 * namespace.len() + 32;
        let most = options.limits().max_source_bytes();
        if source > most {
            return Err(ProofError::LimitExceeded {
                theorem: script.conclusion().qualified_name().to_string(),
                what: "the source in bytes".to_string(),
                found: source as u64,
                limit: most as u64,
            });
        }
        screen(&text, &options.limits()).map_err(ProofError::Profile)?;
        Ok(script)
    }
}
