//! Proofs of circular references that are checked against the statutes.
//!
//! [`try_generate_circular_reference_proof`] accepts a claimed cycle only
//! when every edge of it is a reference that the statutes really contain:
//! statute `A` refers to statute `B` when a `Condition::Custom` with the
//! description `statute:B` occurs anywhere in a precondition or in the
//! condition of an exception of `A` - the same edges as the cycle detection
//! of [`crate::checks::graph`] ([`crate::checks::graph::statute_references`]).
//! A claimed edge that is not there, a statute id that is not among the
//! statutes, an empty cycle or a cycle that visits a statute twice is an
//! error, never a proof.

use crate::checks::graph::{STATUTE_REFERENCE_PREFIX, statute_references};
use crate::checks::walk::for_each_node;
use crate::error::VerifierError;
use crate::{ProofStep, ProofStepType, VerificationProof};
use legalis_core::clock::Clock;
use legalis_core::{Condition, Statute};
use std::collections::HashSet;

/// Where in a statute a reference was found.
fn reference_sites(statute: &Statute, target: &str) -> (bool, bool) {
    let mentions = |roots: Vec<&Condition>| {
        let mut found = false;
        for_each_node(roots, |node| {
            if let Condition::Custom { description } = node
                && description
                    .strip_prefix(STATUTE_REFERENCE_PREFIX)
                    .is_some_and(|t| t.trim() == target)
            {
                found = true;
            }
        });
        found
    };
    let in_preconditions = mentions(statute.preconditions.iter().collect());
    let in_exceptions = mentions(statute.exceptions.iter().map(|e| &e.condition).collect());
    (in_preconditions, in_exceptions)
}

/// A proof that `cycle` is a cycle of references between `statutes`, with
/// every edge checked against the statutes.
///
/// `cycle` is the list of statute ids in the order of the references,
/// either open (`[A, B]`: `A` refers to `B`, `B` refers to `A`) or closed
/// (`[A, B, A]`); a statute that refers to itself is `[A]` (or `[A, A]`).
/// When several statutes share an id, an edge from that id is present when
/// any of them has the reference (the convention of
/// [`crate::checks::graph`]); the proof says so. `clock` gives
/// [`VerificationProof::generated_at`].
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the cycle is empty, visits a
/// statute twice, names a statute that is not among `statutes`, or claims
/// a reference that the statute does not contain.
pub fn try_generate_circular_reference_proof(
    statutes: &[Statute],
    cycle: &[String],
    clock: &dyn Clock,
) -> Result<VerificationProof, VerifierError> {
    let mut path: Vec<&str> = cycle.iter().map(String::as_str).collect();
    if path.len() >= 2 && path.first() == path.last() {
        path.pop();
    }
    if path.is_empty() {
        return Err(VerifierError::invalid_input(
            "a circular reference needs at least one statute",
        ));
    }
    let mut seen = HashSet::new();
    for id in &path {
        if !seen.insert(*id) {
            return Err(VerifierError::invalid_input(format!(
                "the cycle visits statute {id:?} twice; give a simple cycle"
            )));
        }
    }
    let mut steps = Vec::with_capacity(path.len() + 2);
    let mut premise_lines = Vec::with_capacity(path.len());
    for id in &path {
        let count = statutes.iter().filter(|s| s.id == *id).count();
        if count == 0 {
            return Err(VerifierError::invalid_input(format!(
                "statute {id:?} of the cycle is not among the statutes"
            )));
        }
        premise_lines.push(if count == 1 {
            (*id).to_string()
        } else {
            format!("{id} ({count} statutes share this id)")
        });
    }
    steps.push(ProofStep {
        step_number: 1,
        step_type: ProofStepType::Premise,
        description: "Statutes of the cycle, all present in the statute set".to_string(),
        formula: format!("Cycle = [{}]", premise_lines.join(", ")),
        justification: format!(
            "each id was found among the {} statutes given",
            statutes.len()
        ),
        depends_on: vec![],
    });
    for (i, from) in path.iter().enumerate() {
        let to = path[(i + 1) % path.len()];
        let mut sites = Vec::new();
        for (index, statute) in statutes.iter().enumerate().filter(|(_, s)| s.id == *from) {
            if !statute_references(statute).iter().any(|r| r == to) {
                continue;
            }
            let (pre, exc) = reference_sites(statute, to);
            let place = match (pre, exc) {
                (true, true) => "a precondition and an exception",
                (true, false) => "a precondition",
                (false, true) => "an exception",
                (false, false) => "a condition",
            };
            sites.push(format!("statute #{index} ({from}) in {place}"));
        }
        if sites.is_empty() {
            return Err(VerifierError::invalid_input(format!(
                "statute {from:?} does not refer to statute {to:?} \
                 (no condition {STATUTE_REFERENCE_PREFIX}{to} in its preconditions or exceptions)"
            )));
        }
        steps.push(ProofStep {
            step_number: i + 2,
            step_type: ProofStepType::Deduction,
            description: format!("Reference from {from} to {to}"),
            formula: format!("{from} → {to}"),
            justification: format!(
                "the condition {STATUTE_REFERENCE_PREFIX}{to} occurs in {}",
                sites.join("; ")
            ),
            depends_on: vec![1],
        });
    }
    let final_step = path.len() + 2;
    let mut chain: Vec<&str> = path.clone();
    chain.push(path[0]);
    steps.push(ProofStep {
        step_number: final_step,
        step_type: ProofStepType::Contradiction,
        description: "Circular reference".to_string(),
        formula: chain.join(" → "),
        justification: format!(
            "every one of the {} references was found in the statutes, and the last leads back \
             to the first, so evaluating any of them requires evaluating itself",
            path.len()
        ),
        depends_on: (2..final_step).collect(),
    });
    Ok(VerificationProof {
        statute_id: path[0].to_string(),
        claim: format!(
            "Circular reference detected in statutes: {}",
            chain.join(" → ")
        ),
        steps,
        is_complete: true,
        generated_at: clock.now().to_rfc3339(),
    })
}
