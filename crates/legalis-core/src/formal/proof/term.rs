//! The term builder: from goals and their truth values to proof terms.
//!
//! For every goal the builder holds one piece of *evidence*, decided by
//! what the generator believes about the goal on the case at hand:
//!
//! * a goal believed true gets a closed proof term;
//! * a goal believed false gets a *refuter*: a term of type `False` with
//!   one hole, to be filled with a hypothesis of the goal.
//!
//! The rules are in the table of the [module documentation](super). Goals
//! are visited front to back (operands first), so nothing recurses; a
//! definition applied to its arguments is always proved or refuted once,
//! in a lemma of its own, and referred to by name.
//!
//! Nothing here is trusted. If a belief is wrong - a wrong case, a wrong
//! evaluation, a defect of these rules - the term does not have the type
//! of its statement and the kernel rejects the theorem.

use super::error::ProofError;
use super::goal::{Definition, Goals, Measure, Node, Test};
use super::script::{Role, Theorem};
use crate::formal::FactId;
use crate::formal::lean::CORE_LEMMAS;

/// How a proof term may be placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// One name: `True.intro` or an earlier theorem. It needs no brackets
    /// and the elaborator knows its type without being told.
    Name,
    /// `⟨...⟩` proving a conjunction; its fields can be spliced into the
    /// tuple of an enclosing conjunction.
    Tuple,
    /// `⟨...⟩` proving a bi-implication.
    Pair,
    /// Anything else; in argument position it is put in brackets.
    Compound,
}

/// A closed proof term.
#[derive(Debug, Clone)]
struct Proof {
    text: String,
    form: Form,
}

impl Proof {
    fn name(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            form: Form::Name,
        }
    }

    fn compound(text: String) -> Self {
        Self {
            text,
            form: Form::Compound,
        }
    }

    /// The term as an argument of an application.
    fn argument(&self) -> String {
        match self.form {
            Form::Compound => format!("({})", self.text),
            Form::Name | Form::Tuple | Form::Pair => self.text.clone(),
        }
    }
}

/// A term of type `False` with one hole for a hypothesis of the goal:
/// `pre HOLE.p1.p2... post`.
#[derive(Debug, Clone)]
struct Refuter {
    pre: String,
    /// The projections applied to the hypothesis; the last one is applied
    /// first (so an enclosing conjunction only appends).
    path: Vec<u8>,
    post: String,
    /// A closed term of type `goal → False` that is not a `fun`: an
    /// earlier theorem, or a Core lemma applied to its two arguments.
    func: Option<Proof>,
}

impl Refuter {
    /// The hypothesis itself proves `False`.
    fn bare() -> Self {
        Self {
            pre: String::new(),
            path: Vec::new(),
            post: String::new(),
            func: None,
        }
    }

    fn is_bare(&self) -> bool {
        self.pre.is_empty() && self.post.is_empty() && self.path.is_empty()
    }

    /// The refuter with `hole` in its hole.
    fn apply(&self, hole: &str) -> String {
        let mut out = String::with_capacity(
            self.pre.len() + hole.len() + 2 * self.path.len() + self.post.len(),
        );
        out.push_str(&self.pre);
        out.push_str(hole);
        for p in self.path.iter().rev() {
            out.push('.');
            out.push(if *p == 1 { '1' } else { '2' });
        }
        out.push_str(&self.post);
        out
    }
}

/// What the builder holds for a goal.
#[derive(Debug, Clone)]
enum Evidence {
    Proof(Proof),
    Refuter(Refuter),
}

/// The size limits of one theorem.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub(super) ops: u64,
    pub(super) depth: u64,
}

/// Everything a build reads.
pub(super) struct Inputs<'r> {
    pub(super) goals: &'r Goals<'r>,
    pub(super) definitions: &'r [Definition<'r>],
    /// What the generator believes about each goal.
    pub(super) truth: &'r [bool],
    /// The goals the claim depends on.
    pub(super) needed: &'r [bool],
    /// The Lean term of each fact on the case.
    pub(super) literal: &'r dyn Fn(FactId) -> Option<&'r str>,
    pub(super) namespace: &'r str,
    pub(super) label: &'r str,
    pub(super) limits: Limits,
}

/// One build of the terms of a claim.
pub(super) struct Builder<'r> {
    input: &'r Inputs<'r>,
    /// Whether evidence that grows large is moved into lemmas.
    split: bool,
    /// Evidence larger than this is moved into a lemma when `split`.
    threshold: Limits,
    evidence: Vec<Option<Evidence>>,
    lemma_of: Vec<Option<Evidence>>,
    theorems: Vec<Theorem>,
    hypotheses: u64,
    lemmas: u64,
}

fn broken(detail: &str) -> ProofError {
    ProofError::Formal(crate::formal::FormalError::Malformed {
        detail: format!("proof generation: {detail}"),
    })
}

impl<'r> Builder<'r> {
    pub(super) fn new(input: &'r Inputs<'r>, split: bool) -> Self {
        Self {
            input,
            split,
            threshold: Limits {
                ops: (input.limits.ops / 8).max(4),
                depth: (input.limits.depth / 8).max(4),
            },
            evidence: vec![None; input.goals.len()],
            lemma_of: vec![None; input.definitions.len()],
            theorems: Vec::new(),
            hypotheses: 0,
            lemmas: 0,
        }
    }

    /// Builds the evidence of every needed goal and returns the proof of
    /// `root`, with the lemmas it refers to (dependencies first).
    ///
    /// # Errors
    ///
    /// [`ProofError::NotShown`] when `root` is believed false.
    pub(super) fn run(mut self, root: usize) -> Result<(Vec<Theorem>, String), ProofError> {
        for i in 0..self.input.goals.len() {
            if !self.input.needed.get(i).copied().unwrap_or(false) {
                continue;
            }
            let evidence = self.compose(i)?;
            self.store(i, evidence)?;
            if self.split && i != root {
                self.settle(i)?;
            }
        }
        match self.evidence.get_mut(root).and_then(Option::take) {
            Some(Evidence::Proof(proof)) => Ok((self.theorems, proof.text)),
            Some(Evidence::Refuter(_)) => Err(ProofError::NotShown {
                detail: "the statement is false on the case".to_string(),
            }),
            None => Err(broken("the claim has no evidence")),
        }
    }

    fn store(&mut self, i: usize, evidence: Evidence) -> Result<(), ProofError> {
        let slot = self
            .evidence
            .get_mut(i)
            .ok_or_else(|| broken("a goal out of range"))?;
        *slot = Some(evidence);
        Ok(())
    }

    fn truth(&self, i: usize) -> Result<bool, ProofError> {
        self.input
            .truth
            .get(i)
            .copied()
            .ok_or_else(|| broken("a goal without a truth value"))
    }

    fn node(&self, i: usize) -> Result<&'r Node, ProofError> {
        self.input
            .goals
            .node(i)
            .ok_or_else(|| broken("a goal out of range"))
    }

    fn proof(&self, i: usize) -> Result<Proof, ProofError> {
        match self.evidence.get(i) {
            Some(Some(Evidence::Proof(p))) => Ok(p.clone()),
            _ => Err(broken("a goal believed true has no proof")),
        }
    }

    fn refuter(&self, i: usize) -> Result<Refuter, ProofError> {
        match self.evidence.get(i) {
            Some(Some(Evidence::Refuter(r))) => Ok(r.clone()),
            _ => Err(broken("a goal believed false has no refuter")),
        }
    }

    fn hypothesis(&mut self) -> String {
        self.hypotheses += 1;
        format!("h{}", self.hypotheses)
    }

    /// The text of goal `i` with the literals of the case.
    fn text(&self, i: usize) -> Result<String, ProofError> {
        let mut out = String::new();
        self.input
            .goals
            .write(i, self.input.definitions, self.input.literal, &mut out)?;
        Ok(out)
    }

    /// Adds a lemma; returns its fully qualified name.
    fn theorem(&mut self, statement: String, proof: String) -> String {
        self.lemmas += 1;
        let theorem = Theorem::new(
            self.input.namespace,
            format!("t_{}_l{}", self.input.label, self.lemmas),
            statement,
            proof,
            Role::Lemma,
        );
        let name = theorem.qualified_name().to_string();
        self.theorems.push(theorem);
        name
    }

    /// `fun h => refuter[h]`.
    fn closure(&mut self, refuter: &Refuter) -> String {
        let h = self.hypothesis();
        format!("fun {h} => {}", refuter.apply(&h))
    }

    /// `False.elim (refuter[h])`.
    fn absurd(refuter: &Refuter, h: &str) -> String {
        if refuter.is_bare() {
            format!("False.elim {h}")
        } else {
            format!("False.elim ({})", refuter.apply(h))
        }
    }

    /// Moves the evidence of goal `i` into a lemma, unless it is a name
    /// already. A goal `¬ a` believed true is stated as `a → False`: a
    /// theorem whose statement begins with `¬` gives the checker's
    /// elaborator no type for the hypothesis.
    fn hoist(&mut self, i: usize) -> Result<(), ProofError> {
        let evidence = match self.evidence.get(i) {
            Some(Some(e)) => e.clone(),
            _ => return Err(broken("a goal without evidence")),
        };
        let replaced = match evidence {
            Evidence::Proof(p) => {
                if p.form == Form::Name {
                    return Ok(());
                }
                let statement = match self.node(i)? {
                    Node::Not(a) => format!("{} → False", self.text(*a)?),
                    _ => self.text(i)?,
                };
                Evidence::Proof(Proof::name(self.theorem(statement, p.text)))
            }
            Evidence::Refuter(r) => {
                if r.func.as_ref().is_some_and(|f| f.form == Form::Name) {
                    return Ok(());
                }
                let statement = format!("{} → False", self.text(i)?);
                let proof = self.closure(&r);
                let name = self.theorem(statement, proof);
                Evidence::Refuter(Refuter {
                    pre: format!("{name} "),
                    path: Vec::new(),
                    post: String::new(),
                    func: Some(Proof::name(name)),
                })
            }
        };
        self.store(i, replaced)
    }

    /// The proof of goal `i` as the argument of a hypothesis. The
    /// elaborator gives such an argument no expected type, so it must be a
    /// name: anything else is moved into a lemma first.
    fn named_proof(&mut self, i: usize) -> Result<String, ProofError> {
        if self.proof(i)?.form != Form::Name {
            self.hoist(i)?;
        }
        Ok(self.proof(i)?.text)
    }

    /// A closed function `goal i → False` that can be applied to an
    /// argument that is not a hypothesis: never a `fun` (that would be a
    /// redex), so a compound goal is refuted in a lemma first.
    fn function(&mut self, i: usize) -> Result<String, ProofError> {
        if self.refuter(i)?.func.is_none() {
            self.hoist(i)?;
        }
        self.refuter(i)?
            .func
            .map(|f| f.text)
            .ok_or_else(|| broken("a refuting lemma has no name"))
    }

    /// The refutation of goal `i` as a branch of `Or.elim`.
    fn branch(&mut self, i: usize) -> Result<String, ProofError> {
        let r = self.refuter(i)?;
        if let Some(f) = &r.func {
            return Ok(f.argument());
        }
        let h = self.hypothesis();
        Ok(if r.is_bare() {
            // `fun h => h` is mistyped by the elaborator in this position.
            format!("(fun {h} => False.elim {h})")
        } else {
            format!("(fun {h} => {})", r.apply(&h))
        })
    }

    /// The evidence of goal `i` from the evidence of its operands.
    fn compose(&mut self, i: usize) -> Result<Evidence, ProofError> {
        let truth = self.truth(i)?;
        let after = |post: String, path: Vec<u8>| {
            Evidence::Refuter(Refuter {
                pre: String::new(),
                path,
                post,
                func: None,
            })
        };
        Ok(match self.node(i)? {
            Node::Const(_) | Node::Fact(_) => {
                if truth {
                    Evidence::Proof(Proof::name("True.intro"))
                } else {
                    Evidence::Refuter(Refuter::bare())
                }
            }
            Node::Atom {
                test,
                fact,
                numeral,
                rhs,
            } => {
                if truth {
                    Evidence::Proof(Proof::compound(format!("Eq.refl {rhs}")))
                } else {
                    let x = (self.input.literal)(*fact)
                        .ok_or_else(|| broken("a fact without a literal"))?;
                    let test = match test {
                        Test::Blt => format!("Nat.blt {numeral} {x}"),
                        Test::Beq => format!("Nat.beq {x} {numeral}"),
                    };
                    // The comparison evaluates to the other Boolean.
                    let lemma = if *rhs { CORE_LEMMAS[0] } else { CORE_LEMMAS[1] };
                    let func = format!("{lemma} ({test}) (Eq.refl {})", !*rhs);
                    Evidence::Refuter(Refuter {
                        pre: format!("{func} "),
                        path: Vec::new(),
                        post: String::new(),
                        func: Some(Proof::compound(func)),
                    })
                }
            }
            Node::Not(a) => {
                if truth {
                    let r = self.refuter(*a)?;
                    Evidence::Proof(match r.func {
                        Some(f) => f,
                        None => Proof::compound(self.closure(&r)),
                    })
                } else {
                    let argument = self.named_proof(*a)?;
                    after(format!(" {argument}"), Vec::new())
                }
            }
            Node::And { left, right, .. } => {
                if truth {
                    let (l, r) = (self.proof(*left)?, self.proof(*right)?);
                    let rest = match r.form {
                        Form::Tuple => r
                            .text
                            .strip_prefix('⟨')
                            .and_then(|t| t.strip_suffix('⟩'))
                            .unwrap_or(&r.text),
                        _ => &r.text,
                    };
                    Evidence::Proof(Proof {
                        text: format!("⟨{}, {rest}⟩", l.text),
                        form: Form::Tuple,
                    })
                } else {
                    let (part, projection) = if self.truth(*left)? {
                        (*right, 2)
                    } else {
                        (*left, 1)
                    };
                    let mut r = self.refuter(part)?;
                    r.path.push(projection);
                    r.func = None;
                    Evidence::Refuter(r)
                }
            }
            Node::Or { left, right, .. } => {
                if truth {
                    let (side, part) = if self.truth(*left)? {
                        ("Or.inl", *left)
                    } else {
                        ("Or.inr", *right)
                    };
                    let p = self.proof(part)?;
                    Evidence::Proof(Proof::compound(format!("{side} {}", p.argument())))
                } else {
                    let (l, r) = (self.branch(*left)?, self.branch(*right)?);
                    Evidence::Refuter(Refuter {
                        pre: "Or.elim ".to_string(),
                        path: Vec::new(),
                        post: format!(" {l} {r}"),
                        func: None,
                    })
                }
            }
            Node::Implies(a, b) => {
                if truth {
                    let h = self.hypothesis();
                    Evidence::Proof(Proof::compound(if self.truth(*b)? {
                        format!("fun {h} => {}", self.proof(*b)?.text)
                    } else {
                        format!("fun {h} => {}", Self::absurd(&self.refuter(*a)?, &h))
                    }))
                } else {
                    let argument = self.named_proof(*a)?;
                    if self.refuter(*b)?.is_bare() {
                        after(format!(" {argument}"), Vec::new())
                    } else {
                        let f = self.function(*b)?;
                        Evidence::Refuter(Refuter {
                            pre: format!("{f} ("),
                            path: Vec::new(),
                            post: format!(" {argument})"),
                            func: None,
                        })
                    }
                }
            }
            Node::Iff(a, b) => {
                let (ta, tb) = (self.truth(*a)?, self.truth(*b)?);
                if truth {
                    let (h1, h2) = (self.hypothesis(), self.hypothesis());
                    let (there, back) = if ta && tb {
                        (self.proof(*b)?.text, self.proof(*a)?.text)
                    } else {
                        (
                            Self::absurd(&self.refuter(*a)?, &h1),
                            Self::absurd(&self.refuter(*b)?, &h2),
                        )
                    };
                    Evidence::Proof(Proof {
                        text: format!("⟨fun {h1} => {there}, fun {h2} => {back}⟩"),
                        form: Form::Pair,
                    })
                } else {
                    // Exactly one side is true: go from it to the other.
                    let (yes, no, direction) = if ta { (*a, *b, 1) } else { (*b, *a, 2) };
                    let argument = self.named_proof(yes)?;
                    if self.refuter(no)?.is_bare() {
                        after(format!(" {argument}"), vec![direction])
                    } else {
                        let f = self.function(no)?;
                        Evidence::Refuter(Refuter {
                            pre: format!("{f} ("),
                            path: vec![direction],
                            post: format!(" {argument})"),
                            func: None,
                        })
                    }
                }
            }
            Node::App { definition, .. } => self.lemma(i, *definition)?,
        })
    }

    /// The lemma that proves or refutes definition `d` applied to the
    /// case (goal `i`), written at its first use.
    fn lemma(&mut self, i: usize, d: usize) -> Result<Evidence, ProofError> {
        if let Some(Some(known)) = self.lemma_of.get(d) {
            return Ok(known.clone());
        }
        let root = self
            .input
            .definitions
            .get(d)
            .map(|x| x.root)
            .ok_or_else(|| broken("a definition out of range"))?;
        let body = match self.evidence.get(root) {
            Some(Some(e)) => e.clone(),
            _ => return Err(broken("a definition whose body has no evidence")),
        };
        let statement = self.text(i)?;
        let evidence = match body {
            Evidence::Proof(p) => Evidence::Proof(Proof::name(self.theorem(statement, p.text))),
            Evidence::Refuter(r) => {
                let proof = self.closure(&r);
                let name = self.theorem(format!("{statement} → False"), proof);
                Evidence::Refuter(Refuter {
                    pre: format!("{name} "),
                    path: Vec::new(),
                    post: String::new(),
                    func: Some(Proof::name(name)),
                })
            }
        };
        if let Some(slot) = self.lemma_of.get_mut(d) {
            *slot = Some(evidence.clone());
        }
        Ok(evidence)
    }

    /// The measure of the evidence of goal `i` as it stands.
    fn cost(&self, i: usize) -> Measure {
        match self.evidence.get(i) {
            Some(Some(Evidence::Proof(p))) => Measure::of(&p.text),
            Some(Some(Evidence::Refuter(r))) => Measure::of(&r.apply("h")),
            _ => Measure::default(),
        }
    }

    fn hoistable(&self, i: usize) -> bool {
        matches!(
            self.input.goals.node(i),
            Some(
                Node::Not(_)
                    | Node::And { .. }
                    | Node::Or { .. }
                    | Node::Implies(..)
                    | Node::Iff(..)
            )
        )
    }

    /// Whether a lemma for goal `i` with evidence of this measure stays
    /// within the limits: its statement, an arrow, a `fun` and the term.
    fn fits(&self, i: usize, evidence: Measure) -> bool {
        let statement = self.input.goals.size(i);
        statement.ops + evidence.ops + 2 <= self.input.limits.ops
            && statement.depth.max(evidence.depth) <= self.input.limits.depth
    }

    fn large(&self, m: Measure) -> bool {
        m.ops > self.threshold.ops || m.depth > self.threshold.depth
    }

    /// Splitting: evidence that has grown past the threshold becomes a
    /// lemma. When the goal is too large to be the statement of a lemma,
    /// its operands become lemmas instead and the goal keeps a skeleton.
    fn settle(&mut self, i: usize) -> Result<(), ProofError> {
        if !self.hoistable(i) {
            return Ok(());
        }
        let mut cost = self.cost(i);
        if !self.large(cost) {
            return Ok(());
        }
        if !self.fits(i, cost) {
            let operands: Vec<usize> = match self.node(i)? {
                Node::Not(a) => vec![*a],
                Node::And { left, right, .. } | Node::Or { left, right, .. } => {
                    vec![*left, *right]
                }
                Node::Implies(a, b) | Node::Iff(a, b) => vec![*a, *b],
                _ => Vec::new(),
            };
            for operand in operands {
                let inner = self.cost(operand);
                if self.hoistable(operand) && inner.ops > 0 && self.fits(operand, inner) {
                    self.hoist(operand)?;
                }
            }
            let evidence = self.compose(i)?;
            self.store(i, evidence)?;
            cost = self.cost(i);
        }
        if self.large(cost) && self.fits(i, cost) {
            self.hoist(i)?;
        }
        Ok(())
    }
}
