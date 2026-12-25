//! Exact explicit answers for LTL, CTL and CTL\* over a
//! [`TransitionSystem`], with errors instead of guesses.
//!
//! The engines are the ones of this module tree: LTL by the Büchi product
//! and nested depth-first search of [`check_ltl`] (Courcoubetis, Vardi,
//! Wolper and Yannakakis), CTL by the BDD fixpoints of
//! [`check_ctl_symbolic`] (Clarke, Emerson and Sistla). Genuine CTL\* is
//! reduced to LTL by the standard labelling procedure (Emerson and Lei;
//! Baier and Katoen, *Principles of Model Checking*, section 6.8):
//!
//! 1. the innermost state subformulas are decided first, and the states that
//!    satisfy each are added to the model as a fresh atomic proposition;
//! 2. a path formula over those atoms is an LTL formula, `A phi` holds in a
//!    state iff the LTL formula `phi` holds in the model started at that
//!    state, and `E phi` holds iff `A not phi` does not.
//!
//! # Conventions
//!
//! * Paths are infinite. A state without successor (a deadlock) is given a
//!   self-loop, as the symbolic CTL checker does, so a finished run stays in
//!   its last state forever. Transitions to states that do not exist are
//!   ignored.
//! * A system without an initial state, and an initial state that is not a
//!   state of the system, are errors: nothing can be said about them, and
//!   "holds vacuously" would be a fabricated pass.
//! * Formulas are bounded ([`MAX_FORMULA_DEPTH`], [`MAX_FORMULA_NODES`]); a
//!   larger formula is an error, not a stack overflow or an hours-long
//!   construction.

use super::bdd::{CtlModelCheckResult, check_ctl_symbolic, ctl_star_to_ctl};
use super::buchi::check_ltl;
use crate::error::VerifierError;
use crate::{CtlFormula, CtlStarFormula, CtlStarPathFormula, LtlFormula, TransitionSystem};
use std::collections::{BTreeSet, HashSet};

/// The deepest formula the exact checkers accept.
pub const MAX_FORMULA_DEPTH: usize = 128;

/// The largest number of operators and atoms in a formula the exact
/// checkers accept (the Büchi construction is exponential in it).
pub const MAX_FORMULA_NODES: usize = 256;

fn too_big(kind: &str, depth: usize, nodes: usize) -> VerifierError {
    VerifierError::invalid_input(format!(
        "{kind} formula with depth {depth} and {nodes} nodes exceeds the limits of {MAX_FORMULA_DEPTH} levels and {MAX_FORMULA_NODES} nodes"
    ))
}

/// `(depth, nodes)` of a tree given its children function, with an explicit
/// stack. Stops counting once a limit is passed.
fn measure<T>(root: &T, children: impl Fn(&T) -> Vec<&T>) -> (usize, usize) {
    let mut stack = vec![(root, 1usize)];
    let (mut depth, mut nodes) = (0usize, 0usize);
    while let Some((node, level)) = stack.pop() {
        nodes += 1;
        depth = depth.max(level);
        if depth > MAX_FORMULA_DEPTH || nodes > MAX_FORMULA_NODES {
            break;
        }
        for child in children(node) {
            stack.push((child, level + 1));
        }
    }
    (depth, nodes)
}

fn ltl_children(f: &LtlFormula) -> Vec<&LtlFormula> {
    match f {
        LtlFormula::Atom(_) => vec![],
        LtlFormula::Not(a)
        | LtlFormula::Next(a)
        | LtlFormula::Eventually(a)
        | LtlFormula::Always(a) => vec![a],
        LtlFormula::And(a, b)
        | LtlFormula::Or(a, b)
        | LtlFormula::Implies(a, b)
        | LtlFormula::Until(a, b)
        | LtlFormula::Release(a, b) => vec![a, b],
    }
}

fn ctl_children(f: &CtlFormula) -> Vec<&CtlFormula> {
    match f {
        CtlFormula::Atom(_) => vec![],
        CtlFormula::Not(a)
        | CtlFormula::ExistsNext(a)
        | CtlFormula::AllNext(a)
        | CtlFormula::ExistsEventually(a)
        | CtlFormula::AllEventually(a)
        | CtlFormula::ExistsAlways(a)
        | CtlFormula::AllAlways(a) => vec![a],
        CtlFormula::And(a, b)
        | CtlFormula::Or(a, b)
        | CtlFormula::Implies(a, b)
        | CtlFormula::ExistsUntil(a, b)
        | CtlFormula::AllUntil(a, b) => vec![a, b],
    }
}

/// Nodes of a CTL\* formula: state formulas and path formulas.
enum StarNode<'a> {
    State(&'a CtlStarFormula),
    Path(&'a CtlStarPathFormula),
}

fn star_children<'a>(node: &StarNode<'a>) -> Vec<StarNode<'a>> {
    match node {
        StarNode::State(f) => match f {
            CtlStarFormula::Atom(_) => vec![],
            CtlStarFormula::Not(a) => vec![StarNode::State(a)],
            CtlStarFormula::And(a, b)
            | CtlStarFormula::Or(a, b)
            | CtlStarFormula::Implies(a, b) => vec![StarNode::State(a), StarNode::State(b)],
            CtlStarFormula::Exists(p) | CtlStarFormula::All(p) => vec![StarNode::Path(p)],
        },
        StarNode::Path(p) => match p {
            CtlStarPathFormula::State(s) => vec![StarNode::State(s)],
            CtlStarPathFormula::Not(a)
            | CtlStarPathFormula::Next(a)
            | CtlStarPathFormula::Eventually(a)
            | CtlStarPathFormula::Always(a) => vec![StarNode::Path(a)],
            CtlStarPathFormula::And(a, b)
            | CtlStarPathFormula::Or(a, b)
            | CtlStarPathFormula::Until(a, b)
            | CtlStarPathFormula::Release(a, b) => vec![StarNode::Path(a), StarNode::Path(b)],
        },
    }
}

fn ensure_ltl_size(f: &LtlFormula) -> Result<(), VerifierError> {
    let (depth, nodes) = measure(f, ltl_children);
    if depth > MAX_FORMULA_DEPTH || nodes > MAX_FORMULA_NODES {
        return Err(too_big("LTL", depth, nodes));
    }
    Ok(())
}

fn ensure_ctl_size(f: &CtlFormula) -> Result<(), VerifierError> {
    let (depth, nodes) = measure(f, ctl_children);
    if depth > MAX_FORMULA_DEPTH || nodes > MAX_FORMULA_NODES {
        return Err(too_big("CTL", depth, nodes));
    }
    Ok(())
}

fn ensure_star_size(f: &CtlStarFormula) -> Result<(), VerifierError> {
    let mut stack = vec![(StarNode::State(f), 1usize)];
    let (mut max_depth, mut count) = (0usize, 0usize);
    while let Some((node, level)) = stack.pop() {
        count += 1;
        max_depth = max_depth.max(level);
        if max_depth > MAX_FORMULA_DEPTH || count > MAX_FORMULA_NODES {
            return Err(too_big("CTL*", max_depth, count));
        }
        for child in star_children(&node) {
            stack.push((child, level + 1));
        }
    }
    Ok(())
}

/// A copy of `system` in which every state has a successor (a deadlock
/// gets a self-loop) and every transition leads to an existing state.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the system has no initial state or
/// an initial state that is not a state of the system.
pub fn total_system(system: &TransitionSystem) -> Result<TransitionSystem, VerifierError> {
    if system.initial_states.is_empty() {
        return Err(VerifierError::invalid_input(
            "the transition system has no initial state",
        ));
    }
    let mut unknown: Vec<&String> = system
        .initial_states
        .iter()
        .filter(|id| !system.states.contains_key(*id))
        .collect();
    unknown.sort();
    if let Some(id) = unknown.first() {
        return Err(VerifierError::invalid_input(format!(
            "initial state {id:?} is not a state of the transition system"
        )));
    }
    let mut total = system.clone();
    total.transitions.clear();
    for id in system.states.keys() {
        let mut targets: Vec<String> = system
            .transitions
            .get(id)
            .map(|ts| {
                let mut seen = HashSet::new();
                ts.iter()
                    .filter(|t| system.states.contains_key(*t) && seen.insert((*t).clone()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if targets.is_empty() {
            targets.push(id.clone());
        }
        total.transitions.insert(id.clone(), targets);
    }
    Ok(total)
}

/// Whether every infinite path of `system` from an initial state satisfies
/// `formula` (see the [module documentation](self) for the conventions).
///
/// # Errors
///
/// [`VerifierError::InvalidInput`]: no or unknown initial state, or a
/// formula over the limits.
pub fn try_check_ltl(
    system: &TransitionSystem,
    formula: &LtlFormula,
) -> Result<super::buchi::LtlModelCheckResult, VerifierError> {
    ensure_ltl_size(formula)?;
    let total = total_system(system)?;
    Ok(check_ltl(&total, formula))
}

/// Whether every initial state of `system` satisfies the CTL `formula`,
/// with the sorted list of all states that do.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`]: no or unknown initial state, an empty
/// system, or a formula over the limits.
pub fn try_check_ctl(
    system: &TransitionSystem,
    formula: &CtlFormula,
) -> Result<CtlModelCheckResult, VerifierError> {
    ensure_ctl_size(formula)?;
    let total = total_system(system)?;
    check_ctl_symbolic(&total, formula).map_err(|e| VerifierError::invalid_input(e.to_string()))
}

/// Whether every initial state of `system` satisfies the CTL\* `formula`,
/// with the sorted list of all states that do. Formulas in the CTL fragment
/// go to the symbolic CTL engine; the rest are reduced to LTL (see the
/// [module documentation](self)).
///
/// # Errors
///
/// [`VerifierError::InvalidInput`]: no or unknown initial state, or a
/// formula over the limits.
pub fn try_check_ctl_star(
    system: &TransitionSystem,
    formula: &CtlStarFormula,
) -> Result<CtlModelCheckResult, VerifierError> {
    ensure_star_size(formula)?;
    if let Some(ctl) = ctl_star_to_ctl(formula) {
        return try_check_ctl(system, &ctl);
    }
    check_ctl_star_by_labelling(system, formula)
}

/// The labelling reduction on its own, also for formulas in the CTL
/// fragment (the tests compare it with the symbolic engine).
pub(crate) fn check_ctl_star_by_labelling(
    system: &TransitionSystem,
    formula: &CtlStarFormula,
) -> Result<CtlModelCheckResult, VerifierError> {
    ensure_star_size(formula)?;
    let total = total_system(system)?;
    let mut labeller = Labeller::new(total);
    let satisfying = labeller.states_satisfying(formula)?;
    let holds = labeller
        .system
        .initial_states
        .iter()
        .all(|id| satisfying.contains(id));
    Ok(CtlModelCheckResult {
        holds,
        satisfying_states: satisfying.into_iter().collect(),
    })
}

/// The labelling procedure: a model that grows one fresh atom per decided
/// state subformula.
struct Labeller {
    system: TransitionSystem,
    all: BTreeSet<String>,
    used: HashSet<String>,
    fresh: usize,
}

impl Labeller {
    fn new(system: TransitionSystem) -> Self {
        let all = system.states.keys().cloned().collect();
        let used = system
            .states
            .values()
            .flat_map(|s| s.propositions.iter().cloned())
            .collect();
        Self {
            system,
            all,
            used,
            fresh: 0,
        }
    }

    /// An atomic proposition name no state and no earlier label uses.
    fn fresh_name(&mut self) -> String {
        loop {
            let name = format!("\u{1}ctl*:{}", self.fresh);
            self.fresh += 1;
            if self.used.insert(name.clone()) {
                return name;
            }
        }
    }

    /// The states in which a state formula holds.
    fn states_satisfying(
        &mut self,
        formula: &CtlStarFormula,
    ) -> Result<BTreeSet<String>, VerifierError> {
        Ok(match formula {
            CtlStarFormula::Atom(p) => self
                .system
                .states
                .values()
                .filter(|s| s.satisfies(p))
                .map(|s| s.id.clone())
                .collect(),
            CtlStarFormula::Not(f) => {
                let inner = self.states_satisfying(f)?;
                self.all.difference(&inner).cloned().collect()
            }
            CtlStarFormula::And(a, b) => {
                let (left, right) = (self.states_satisfying(a)?, self.states_satisfying(b)?);
                left.intersection(&right).cloned().collect()
            }
            CtlStarFormula::Or(a, b) => {
                let (left, right) = (self.states_satisfying(a)?, self.states_satisfying(b)?);
                left.union(&right).cloned().collect()
            }
            CtlStarFormula::Implies(a, b) => {
                let (left, right) = (self.states_satisfying(a)?, self.states_satisfying(b)?);
                let not_left: BTreeSet<String> = self.all.difference(&left).cloned().collect();
                not_left.union(&right).cloned().collect()
            }
            CtlStarFormula::All(path) => {
                let ltl = self.translate_to_ltl(path)?;
                self.states_where_all_paths(&ltl)?
            }
            CtlStarFormula::Exists(path) => {
                let ltl = LtlFormula::not(self.translate_to_ltl(path)?);
                let none: BTreeSet<String> = self.states_where_all_paths(&ltl)?;
                self.all.difference(&none).cloned().collect()
            }
        })
    }

    /// The states from which every infinite path satisfies `ltl`.
    fn states_where_all_paths(&self, ltl: &LtlFormula) -> Result<BTreeSet<String>, VerifierError> {
        let mut result = BTreeSet::new();
        for id in &self.all {
            let mut from = self.system.clone();
            from.initial_states = std::iter::once(id.clone()).collect();
            if check_ltl(&from, ltl).holds {
                result.insert(id.clone());
            }
        }
        Ok(result)
    }

    /// The LTL formula of a path formula, its maximal state subformulas
    /// replaced by fresh atoms labelling the states that satisfy them.
    fn translate_to_ltl(&mut self, path: &CtlStarPathFormula) -> Result<LtlFormula, VerifierError> {
        Ok(match path {
            CtlStarPathFormula::State(state) => {
                if let CtlStarFormula::Atom(p) = state.as_ref() {
                    return Ok(LtlFormula::Atom(p.clone()));
                }
                let states = self.states_satisfying(state)?;
                let name = self.fresh_name();
                for id in &states {
                    if let Some(s) = self.system.states.get_mut(id) {
                        s.propositions.insert(name.clone());
                    }
                }
                LtlFormula::Atom(name)
            }
            CtlStarPathFormula::Not(a) => LtlFormula::not(self.translate_to_ltl(a)?),
            CtlStarPathFormula::And(a, b) => {
                LtlFormula::and(self.translate_to_ltl(a)?, self.translate_to_ltl(b)?)
            }
            CtlStarPathFormula::Or(a, b) => {
                LtlFormula::or(self.translate_to_ltl(a)?, self.translate_to_ltl(b)?)
            }
            CtlStarPathFormula::Next(a) => LtlFormula::next(self.translate_to_ltl(a)?),
            CtlStarPathFormula::Eventually(a) => LtlFormula::eventually(self.translate_to_ltl(a)?),
            CtlStarPathFormula::Always(a) => LtlFormula::always(self.translate_to_ltl(a)?),
            CtlStarPathFormula::Until(a, b) => {
                LtlFormula::until(self.translate_to_ltl(a)?, self.translate_to_ltl(b)?)
            }
            CtlStarPathFormula::Release(a, b) => {
                LtlFormula::release(self.translate_to_ltl(a)?, self.translate_to_ltl(b)?)
            }
        })
    }
}
