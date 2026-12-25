//! Counterexample-guided abstraction refinement for the question "can this
//! statute apply?".
//!
//! The loop follows Clarke, Grumberg, Jha, Lu and Veith, "Counterexample-
//! guided abstraction refinement" (CAV 2000), in the lazy form used by
//! DPLL(T) solvers (Barrett, Sebastiani, Seshia and Tinelli, "Satisfiability
//! Modulo Theories", Handbook of Satisfiability, ch. 26, 2009):
//!
//! 1. **Abstraction.** The applicability condition of the statute - every
//!    precondition, and the negation of every exception condition - is
//!    abstracted to its propositional skeleton: each maximal sub-condition
//!    that is not `And`, `Or` or `Not` is an *atom* and becomes a free
//!    Boolean variable. The abstraction over-approximates: every concrete
//!    context in which the statute applies satisfies the skeleton.
//! 2. **Abstract check.** A backtracking search with three-valued pruning
//!    looks for a partial assignment of the atoms under which the skeleton
//!    is true and no learned lemma is violated. None: the statute cannot
//!    apply (the abstraction is sound, so this answer is exact).
//! 3. **Concretisation.** The assigned atoms, as literals, are checked
//!    together with the statute's period of validity by the exact decider
//!    of [`crate::checks::logic::can_apply`]. Satisfiable: a real witness,
//!    the statute can apply.
//! 4. **Refinement.** Unsatisfiable: the abstract counterexample was
//!    spurious. The literal set is shrunk to a minimal unsatisfiable subset
//!    (deletion-based: a literal is dropped when the rest stays
//!    unsatisfiable), and the negation of that core is learned as a lemma
//!    (a clause), which excludes the spurious counterexample and every
//!    other assignment that contains the core. Back to step 2.
//!
//! Every lemma excludes at least the counterexample that produced it, so
//! the loop ends; it is also bounded by a refinement budget. What the exact
//! decider cannot decide, a skeleton with more than [`MAX_ATOMS`] atoms, a
//! search over more than [`MAX_SEARCH_NODES`] nodes, a condition nested
//! deeper than [`legalis_core::MAX_CONDITION_DEPTH`] and an exhausted
//! budget give [`CegarVerdict::Undecided`], never an answer.

use super::{AbstractionLevel, CEGARState};
use crate::checks::logic::{Decision, can_apply};
use legalis_core::{Condition, MAX_CONDITION_DEPTH, Statute};

/// The most atoms an abstraction may have.
pub const MAX_ATOMS: usize = 64;

/// The most search nodes one abstract check may visit.
pub const MAX_SEARCH_NODES: usize = 1 << 20;

/// One atom with a polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Literal {
    /// The atom's index in [`CegarRun::atoms`].
    pub atom: usize,
    /// Whether the atom holds (`true`) or does not hold (`false`).
    pub positive: bool,
}

/// The answer of a CEGAR run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CegarVerdict {
    /// The statute can apply; `witness` describes a context in which it
    /// does (from the exact decider).
    CanApply {
        /// A description of the witness, if the decider gave one.
        witness: Option<String>,
    },
    /// No context satisfies the statute's applicability condition.
    CannotApply,
    /// The run did not decide.
    Undecided {
        /// Why.
        reason: String,
    },
}

impl CegarVerdict {
    /// The verdict as a [`Decision`] on "can the statute apply".
    #[must_use]
    pub fn as_decision(&self) -> Decision {
        match self {
            Self::CanApply { witness } => Decision::Yes {
                evidence: witness.clone(),
            },
            Self::CannotApply => Decision::No { evidence: None },
            Self::Undecided { reason } => Decision::Undecided {
                reason: reason.clone(),
            },
        }
    }
}

/// The record of one CEGAR run.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CegarRun {
    /// The statute's id.
    pub statute_id: String,
    /// The atoms of the abstraction.
    pub atoms: Vec<Condition>,
    /// The learned lemmas: each is the minimal unsatisfiable core of a
    /// spurious counterexample (the lemma is its negation).
    pub cores: Vec<Vec<Literal>>,
    /// The spurious abstract counterexamples, in the order they were found.
    pub spurious: Vec<Vec<Literal>>,
    /// The verdict.
    pub verdict: CegarVerdict,
}

impl CegarRun {
    /// The number of refinements (spurious counterexamples eliminated).
    #[must_use]
    pub fn refinements(&self) -> usize {
        self.cores.len()
    }

    /// `literal` as text (`age >= 65`, `not (age >= 65)`).
    #[must_use]
    pub fn describe_literal(&self, literal: Literal) -> String {
        match self.atoms.get(literal.atom) {
            Some(atom) if literal.positive => format!("{atom}"),
            Some(atom) => format!("not ({atom})"),
            None => format!("atom {}", literal.atom),
        }
    }

    /// A conjunction of literals as text.
    #[must_use]
    pub fn describe_conjunction(&self, literals: &[Literal]) -> String {
        if literals.is_empty() {
            return "true".to_string();
        }
        literals
            .iter()
            .map(|l| self.describe_literal(*l))
            .collect::<Vec<_>>()
            .join(" and ")
    }

    /// The run as a [`CEGARState`]: the predicates are the atoms followed
    /// by the learned lemmas, the counterexamples are the spurious ones,
    /// `iterations` counts the refinements, and the abstraction is complete
    /// exactly when the run decided. `precision` is the share of atoms that
    /// occur in a learned lemma (1 for an abstraction without atoms).
    #[must_use]
    pub fn to_state(&self, max_iterations: usize) -> CEGARState {
        let mut predicates: Vec<String> = self.atoms.iter().map(|a| format!("{a}")).collect();
        for core in &self.cores {
            predicates.push(format!("lemma: not ({})", self.describe_conjunction(core)));
        }
        let mut tracked = vec![false; self.atoms.len()];
        for literal in self.cores.iter().flatten() {
            if let Some(t) = tracked.get_mut(literal.atom) {
                *t = true;
            }
        }
        let precision = if self.atoms.is_empty() {
            1.0
        } else {
            tracked.iter().filter(|t| **t).count() as f64 / self.atoms.len() as f64
        };
        let mut level = AbstractionLevel::new(self.refinements(), predicates);
        level.precision = precision;
        level.is_complete = !matches!(self.verdict, CegarVerdict::Undecided { .. });
        CEGARState {
            current_abstraction: level,
            counterexamples: self
                .spurious
                .iter()
                .map(|c| self.describe_conjunction(c))
                .collect(),
            iterations: self.refinements(),
            max_iterations,
        }
    }
}

/// The propositional skeleton.
#[derive(Debug, Clone)]
enum Node {
    Atom(usize),
    Not(Box<Node>),
    And(Vec<Node>),
    Or(Vec<Node>),
}

/// Kleene three-valued truth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Truth {
    True,
    False,
    Unknown,
}

struct Builder {
    atoms: Vec<Condition>,
}

impl Builder {
    fn atom(&mut self, condition: &Condition) -> Result<usize, String> {
        if let Some(i) = self.atoms.iter().position(|a| a == condition) {
            return Ok(i);
        }
        if self.atoms.len() >= MAX_ATOMS {
            return Err(format!("the abstraction has more than {MAX_ATOMS} atoms"));
        }
        self.atoms.push(condition.clone());
        Ok(self.atoms.len() - 1)
    }

    /// The skeleton of `condition` (nesting checked by the caller, so the
    /// recursion is bounded by [`MAX_CONDITION_DEPTH`]).
    fn build(&mut self, condition: &Condition) -> Result<Node, String> {
        Ok(match condition {
            Condition::And(l, r) => Node::And(vec![self.build(l)?, self.build(r)?]),
            Condition::Or(l, r) => Node::Or(vec![self.build(l)?, self.build(r)?]),
            Condition::Not(inner) => Node::Not(Box::new(self.build(inner)?)),
            other => Node::Atom(self.atom(other)?),
        })
    }
}

fn truth_of(node: &Node, assignment: &[Option<bool>]) -> Truth {
    match node {
        Node::Atom(i) => match assignment.get(*i).copied().flatten() {
            Some(true) => Truth::True,
            Some(false) => Truth::False,
            None => Truth::Unknown,
        },
        Node::Not(inner) => match truth_of(inner, assignment) {
            Truth::True => Truth::False,
            Truth::False => Truth::True,
            Truth::Unknown => Truth::Unknown,
        },
        Node::And(parts) => {
            let mut out = Truth::True;
            for part in parts {
                match truth_of(part, assignment) {
                    Truth::False => return Truth::False,
                    Truth::Unknown => out = Truth::Unknown,
                    Truth::True => {}
                }
            }
            out
        }
        Node::Or(parts) => {
            let mut out = Truth::False;
            for part in parts {
                match truth_of(part, assignment) {
                    Truth::True => return Truth::True,
                    Truth::Unknown => out = Truth::Unknown,
                    Truth::False => {}
                }
            }
            out
        }
    }
}

/// Whether the assignment makes every literal of `core` true (then the
/// lemma "not core" is violated).
fn violates(core: &[Literal], assignment: &[Option<bool>]) -> bool {
    core.iter()
        .all(|l| assignment.get(l.atom).copied().flatten() == Some(l.positive))
}

enum Search {
    Model(Vec<Literal>),
    NoModel,
    Budget,
}

/// The abstract check: a partial assignment under which `formula` is true
/// and no core is fully true.
fn abstract_model(
    formula: &Node,
    atom_count: usize,
    cores: &[Vec<Literal>],
    nodes: &mut usize,
) -> Search {
    let mut assignment: Vec<Option<bool>> = vec![None; atom_count];
    // Explicit stack of (atom, value tried); depth-first, `true` first.
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let mut next_atom = 0usize;
    loop {
        *nodes += 1;
        if *nodes > MAX_SEARCH_NODES {
            return Search::Budget;
        }
        let truth = truth_of(formula, &assignment);
        let conflict =
            truth == Truth::False || cores.iter().any(|core| violates(core, &assignment));
        if !conflict && truth == Truth::True {
            let model = assignment
                .iter()
                .enumerate()
                .filter_map(|(atom, v)| v.map(|positive| Literal { atom, positive }))
                .collect();
            return Search::Model(model);
        }
        if !conflict && next_atom < atom_count {
            assignment[next_atom] = Some(true);
            stack.push((next_atom, true));
            next_atom += 1;
            continue;
        }
        // Backtrack to the last atom still set to true and flip it.
        loop {
            match stack.pop() {
                None => return Search::NoModel,
                Some((atom, true)) => {
                    assignment[atom] = Some(false);
                    stack.push((atom, false));
                    next_atom = atom + 1;
                    break;
                }
                Some((atom, false)) => {
                    assignment[atom] = None;
                }
            }
        }
    }
}

/// A statute that applies exactly when all `literals` hold, within the
/// period of validity of `statute`.
fn carrier(statute: &Statute, atoms: &[Condition], literals: &[Literal]) -> Statute {
    let mut s = Statute::new(
        statute.id.clone(),
        statute.title.clone(),
        statute.effect.clone(),
    );
    s.temporal_validity = statute.temporal_validity.clone();
    s.preconditions = literals
        .iter()
        .filter_map(|l| {
            atoms.get(l.atom).map(|a| {
                if l.positive {
                    a.clone()
                } else {
                    Condition::Not(Box::new(a.clone()))
                }
            })
        })
        .collect();
    s
}

/// The deletion-based minimal unsatisfiable subset of `literals` (known to
/// be unsatisfiable with the validity of `statute`). A literal whose removal
/// the decider cannot decide is kept, so the result is always unsatisfiable.
fn minimal_core(statute: &Statute, atoms: &[Condition], literals: &[Literal]) -> Vec<Literal> {
    let mut core = literals.to_vec();
    let mut i = core.len();
    while i > 0 {
        i -= 1;
        let mut without = core.clone();
        without.remove(i);
        if can_apply(&carrier(statute, atoms, &without)).is_no() {
            core = without;
        }
    }
    core
}

/// Runs CEGAR on "can `statute` apply?" with at most `max_refinements`
/// refinements (see the [module documentation](self)).
#[must_use]
pub fn run_cegar(statute: &Statute, max_refinements: usize) -> CegarRun {
    let mut run = CegarRun {
        statute_id: statute.id.clone(),
        atoms: Vec::new(),
        cores: Vec::new(),
        spurious: Vec::new(),
        verdict: CegarVerdict::Undecided {
            reason: String::new(),
        },
    };
    let undecided = |reason: String| CegarVerdict::Undecided { reason };
    let roots: Vec<&Condition> = statute
        .preconditions
        .iter()
        .chain(statute.exceptions.iter().map(|e| &e.condition))
        .collect();
    if roots.iter().any(|c| c.exceeds_nesting(MAX_CONDITION_DEPTH)) {
        run.verdict = undecided(format!(
            "a condition is nested deeper than {MAX_CONDITION_DEPTH} levels"
        ));
        return run;
    }
    let mut builder = Builder { atoms: Vec::new() };
    let mut parts = Vec::new();
    for pre in &statute.preconditions {
        match builder.build(pre) {
            Ok(node) => parts.push(node),
            Err(reason) => {
                run.verdict = undecided(reason);
                return run;
            }
        }
    }
    for exception in &statute.exceptions {
        match builder.build(&exception.condition) {
            Ok(node) => parts.push(Node::Not(Box::new(node))),
            Err(reason) => {
                run.verdict = undecided(reason);
                return run;
            }
        }
    }
    run.atoms = builder.atoms;
    let formula = Node::And(parts);
    let mut nodes = 0usize;
    loop {
        match abstract_model(&formula, run.atoms.len(), &run.cores, &mut nodes) {
            Search::Budget => {
                run.verdict = undecided(format!(
                    "the abstract search visited more than {MAX_SEARCH_NODES} nodes"
                ));
                return run;
            }
            Search::NoModel => {
                run.verdict = CegarVerdict::CannotApply;
                return run;
            }
            Search::Model(literals) => match can_apply(&carrier(statute, &run.atoms, &literals)) {
                Decision::Yes { evidence } => {
                    run.verdict = CegarVerdict::CanApply { witness: evidence };
                    return run;
                }
                Decision::Undecided { reason } => {
                    run.verdict = undecided(format!(
                        "the counterexample {} was not decided: {reason}",
                        run.describe_conjunction(&literals)
                    ));
                    return run;
                }
                _ => {
                    if run.refinements() >= max_refinements {
                        run.verdict = undecided(format!(
                            "the refinement budget of {max_refinements} was used up"
                        ));
                        return run;
                    }
                    let core = minimal_core(statute, &run.atoms, &literals);
                    run.spurious.push(literals);
                    run.cores.push(core);
                }
            },
        }
    }
}
