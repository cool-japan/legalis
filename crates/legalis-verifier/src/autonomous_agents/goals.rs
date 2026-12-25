//! Decomposing "statute S passes verification" into goals that are each
//! discharged by an exact check.
//!
//! [`VerificationGoal::for_statute`] builds the goal tree of one statute:
//!
//! * the root, "S passes the per-statute checks", is the conjunction of
//!   * "S can apply" ([`crate::checks::pipeline::dead_statute`]),
//!   * "S complies with the constitutional principles" (the verifier's
//!     principles and registered predicates),
//!   * "the redundancy check of S finds no error"
//!     ([`crate::checks::pipeline::redundant_conditions`]; redundant
//!     preconditions are suggestions, not errors) and
//!   * "the unreachable-branch check of S finds no error"
//!     ([`crate::checks::pipeline::unreachable_branches`]; unreachable
//!     branches are warnings);
//!
//!   exactly what [`crate::StatuteVerifier::verify_single_report`] runs, so
//!   the root is proven exactly when every one of them is;
//! * with depth 2 or more, "S can apply" gets one subgoal per precondition
//!   ("precondition i can hold", [`crate::checks::logic::satisfiable`]) and
//!   per exception ("exception j does not always hold",
//!   [`crate::checks::logic::tautology`]). They are *necessary* conditions:
//!   the conjunction of the preconditions can be unsatisfiable while each
//!   precondition is satisfiable, so these children never prove their
//!   parent; a refuted child settles the parent as failed when the parent's
//!   own check did not decide.
//!
//! Status words: [`GoalStatus::Proven`] means "decided yes by the exact
//! procedures of [`crate::checks`]" (not a kernel-checked proof);
//! [`GoalStatus::Failed`] means the goal was refuted *or* not decided - the
//! description of an undecided goal ends with `(not decided: <reason>)`.
//! A goal is never proven when its check did not decide.

use super::{GoalStatus, VerificationGoal};
use crate::StatuteVerifier;
use crate::checks::logic::{Decision, satisfiable, tautology};
use crate::checks::walk::for_each_node;
use crate::checks::{Outcome, VerificationReport, pipeline};
use legalis_core::{Condition, Statute};

/// The suffix of the description of a goal that was not decided.
pub const NOT_DECIDED_MARKER: &str = "(not decided: ";

/// The number of condition nodes of `conditions`.
fn node_count<'a>(conditions: impl IntoIterator<Item = &'a Condition>) -> usize {
    let mut n = 0usize;
    for_each_node(conditions, |_| n += 1);
    n
}

/// One goal with its decision: `Some(true)` proven, `Some(false)` refuted,
/// `None` not decided.
struct Discharged {
    goal: VerificationGoal,
    decided: Option<bool>,
}

fn goal(description: String, complexity: usize, decided: Option<bool>, why: &str) -> Discharged {
    let mut g = VerificationGoal::new(description, complexity as f64);
    match decided {
        Some(true) => g.status = GoalStatus::Proven,
        Some(false) => g.status = GoalStatus::Failed,
        None => {
            g.status = GoalStatus::Failed;
            g.description = format!("{} {NOT_DECIDED_MARKER}{why})", g.description);
        }
    }
    Discharged { goal: g, decided }
}

/// The decision of a check's report and, when undecided, why.
fn from_report(report: &VerificationReport) -> (Option<bool>, String) {
    match report.outcome() {
        Outcome::Passed => (Some(true), String::new()),
        Outcome::Failed => (Some(false), String::new()),
        _ => (
            None,
            report
                .unchecked
                .iter()
                .map(|u| u.reason.clone())
                .collect::<Vec<_>>()
                .join("; "),
        ),
    }
}

fn from_decision(decision: &Decision) -> (Option<bool>, String) {
    match decision {
        Decision::Yes { .. } => (Some(true), String::new()),
        Decision::No { .. } => (Some(false), String::new()),
        Decision::Undecided { reason } => (None, reason.clone()),
    }
}

fn attach(parent: &mut Discharged, children: Vec<Discharged>) {
    for mut child in children {
        child.goal.parent_id = Some(parent.goal.id.clone());
        parent.goal.subgoals.push(child.goal);
    }
}

/// "S can apply", with the per-condition children at depth 2 or more.
fn can_apply_goal(statute: &Statute, depth: usize) -> Discharged {
    let roots: Vec<&Condition> = statute
        .preconditions
        .iter()
        .chain(statute.exceptions.iter().map(|e| &e.condition))
        .collect();
    let (decided, why) = from_report(&pipeline::dead_statute(statute));
    let mut parent = goal(
        format!("Statute {:?} can apply", statute.id),
        node_count(roots),
        decided,
        &why,
    );
    if depth < 2 {
        return parent;
    }
    let mut children = Vec::new();
    for (i, pre) in statute.preconditions.iter().enumerate() {
        let (d, why) = from_decision(&satisfiable(pre));
        children.push(goal(
            format!(
                "Precondition {} of statute {:?} can hold",
                i + 1,
                statute.id
            ),
            node_count([pre]),
            d,
            &why,
        ));
    }
    for (j, exception) in statute.exceptions.iter().enumerate() {
        let (d, why) = from_decision(&tautology(&exception.condition).negate());
        children.push(goal(
            format!(
                "Exception {} of statute {:?} does not always hold",
                j + 1,
                statute.id
            ),
            node_count([&exception.condition]),
            d,
            &why,
        ));
    }
    // A refuted necessary condition settles an undecided parent.
    if parent.decided.is_none() && children.iter().any(|c| c.decided == Some(false)) {
        parent = goal(
            format!("Statute {:?} can apply", statute.id),
            parent.goal.complexity as usize,
            Some(false),
            "",
        );
    }
    attach(&mut parent, children);
    parent
}

impl VerificationGoal {
    /// The goal tree of `statute` under `verifier`, decomposed to `depth`
    /// levels and discharged (see [`crate::autonomous_agents::goals`]):
    /// depth 0 decides the root with
    /// [`StatuteVerifier::verify_single_report`] alone, depth 1 adds the four
    /// check goals, depth 2 or more the per-condition goals. `complexity` is
    /// the number of condition nodes involved.
    #[must_use]
    pub fn for_statute(statute: &Statute, verifier: &StatuteVerifier, depth: usize) -> Self {
        let description = format!("Statute {:?} passes the per-statute checks", statute.id);
        let complexity = node_count(
            statute
                .preconditions
                .iter()
                .chain(statute.exceptions.iter().map(|e| &e.condition)),
        );
        if depth == 0 {
            let (decided, why) = from_report(&verifier.verify_single_report(statute));
            return goal(description, complexity, decided, &why).goal;
        }
        let checks = vec![
            can_apply_goal(statute, depth),
            {
                let (d, why) = from_report(&verifier.constitutional_report(statute));
                goal(
                    format!(
                        "Statute {:?} complies with the constitutional principles",
                        statute.id
                    ),
                    complexity,
                    d,
                    &why,
                )
            },
            {
                let (d, why) = from_report(&pipeline::redundant_conditions(statute));
                goal(
                    format!(
                        "The redundancy check of statute {:?} finds no error",
                        statute.id
                    ),
                    complexity,
                    d,
                    &why,
                )
            },
            {
                let (d, why) = from_report(&pipeline::unreachable_branches(statute));
                goal(
                    format!(
                        "The unreachable-branch check of statute {:?} finds no error",
                        statute.id
                    ),
                    complexity,
                    d,
                    &why,
                )
            },
        ];
        let decided = if checks.iter().any(|c| c.decided == Some(false)) {
            Some(false)
        } else if checks.iter().all(|c| c.decided == Some(true)) {
            Some(true)
        } else {
            None
        };
        let mut root = goal(
            description,
            complexity,
            decided,
            "a check goal was not decided",
        );
        attach(&mut root, checks);
        root.goal
    }
}
