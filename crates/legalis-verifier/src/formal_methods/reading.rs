//! The consistency obligation of one statute, read from the formal reading
//! of legalis-core, and the search for a case that discharges it.
//!
//! The obligation is the claim of `legalis_core::formal::Statement::CanApply`:
//! there are values of the facts of the statute, each within the range of
//! its fact, satisfying the domain formulas of the specification, for which
//! the formula "the statute applies" ([`StatuteSpec::applies`]) is true.
//! Nothing here translates a [`legalis_core::Condition`]: the formulas are
//! those [`legalis_core::formal::lower`] wrote, printed by the targets of
//! [`super::targets`].
//!
//! [`StatuteSpec::applies`]: legalis_core::formal::StatuteSpec::applies

use crate::error::VerifierError;
use legalis_core::formal::{
    Assignment, FactId, FormalSpec, Formula, FormulaId, Truth, eval, from_context, lower, replay,
};
use legalis_core::{AttributeBasedContext, EvaluationContext, Statute};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The consistency obligation of one statute.
pub(crate) struct Obligation {
    /// The formal reading of the statute alone.
    pub(crate) spec: FormalSpec,
    /// The facts the obligation mentions, ascending.
    pub(crate) facts: Vec<FactId>,
    /// "The statute applies".
    pub(crate) applies: FormulaId,
    /// The domain formulas of the specification.
    pub(crate) domain: Vec<FormulaId>,
    /// The ids of the abstractions the reading depends on (a proof holds
    /// only modulo them).
    pub(crate) abstractions: Vec<String>,
    /// The assumptions restricting the cases covered.
    pub(crate) assumptions: Vec<String>,
}

/// The formal reading of `statute` and its consistency obligation.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the statute cannot be read
/// formally (a limit of the reading, no digest).
pub(crate) fn obligation(statute: &Statute) -> Result<Obligation, VerifierError> {
    let lowered = lower(std::slice::from_ref(statute)).map_err(|e| {
        VerifierError::invalid_input(format!(
            "statute {:?} cannot be read formally: {e}",
            statute.id
        ))
    })?;
    let spec = lowered.into_spec();
    let applies = spec
        .statutes()
        .first()
        .map(|s| s.applies())
        .ok_or_else(|| VerifierError::invalid_input("the formal reading has no statute"))?;
    let domain: Vec<FormulaId> = spec.domain().iter().map(|d| d.formula()).collect();
    let mut roots = domain.clone();
    roots.push(applies);
    let facts = facts_of(&spec, &roots)?;
    let abstractions = spec
        .abstractions()
        .iter()
        .map(|a| a.id().to_string())
        .collect();
    let assumptions = spec
        .assumptions()
        .iter()
        .map(|a| a.text().to_string())
        .collect();
    Ok(Obligation {
        spec,
        facts,
        applies,
        domain,
        abstractions,
        assumptions,
    })
}

/// The formulas reachable from `roots`, ascending (every node refers only
/// to earlier nodes, so ascending order is a valid evaluation order).
pub(crate) fn reachable(
    spec: &FormalSpec,
    roots: &[FormulaId],
) -> Result<Vec<FormulaId>, VerifierError> {
    let pool = spec.formulas();
    let mut seen: BTreeSet<FormulaId> = BTreeSet::new();
    let mut stack: Vec<FormulaId> = roots.to_vec();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let node = pool
            .node(id)
            .ok_or_else(|| VerifierError::invalid_input("a formula refers to a missing node"))?;
        match node {
            Formula::Not(a) => stack.push(*a),
            Formula::And(items) | Formula::Or(items) => stack.extend(items.iter().copied()),
            _ => {}
        }
    }
    Ok(seen.into_iter().collect())
}

fn facts_of(spec: &FormalSpec, roots: &[FormulaId]) -> Result<Vec<FactId>, VerifierError> {
    let pool = spec.formulas();
    let mut facts = BTreeSet::new();
    for id in reachable(spec, roots)? {
        match pool.node(id) {
            Some(Formula::Prop(f)) => {
                facts.insert(*f);
            }
            Some(Formula::IsSymbol { fact, .. }) => {
                facts.insert(*fact);
            }
            Some(Formula::Linear { terms, .. }) => {
                facts.extend(terms.iter().map(|(f, _)| *f));
            }
            _ => {}
        }
    }
    Ok(facts.into_iter().collect())
}

/// Whether `assignment` discharges the obligation: the reading says the
/// statute applies and the domain holds, and the ordinary evaluator,
/// asked on `context`, agrees that the statute applies.
fn discharges<C: EvaluationContext + ?Sized>(
    statute: &Statute,
    ob: &Obligation,
    assignment: &Assignment,
    context: &C,
) -> bool {
    let Ok(evaluation) = eval(&ob.spec, assignment) else {
        return false;
    };
    let read = matches!(evaluation.statute(0), Some(Truth::True))
        && evaluation.domain_holds()
        && evaluation.formula(ob.applies) == Some(true);
    read && matches!(
        replay(std::slice::from_ref(statute), context).first(),
        Some(Truth::True)
    )
}

/// A case that discharges the obligation: the first of `cases` (attributes
/// read as [`AttributeBasedContext`] reads them) that does, then - with the
/// feature `smt-solver` - a case the OxiZ solver of legalis-formal finds.
/// Every case is replayed through the evaluator before it is used.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the solver reports that no case
/// exists (the statute is dead by the solver's word).
pub(crate) fn find_witness(
    statute: &Statute,
    ob: &Obligation,
    cases: &[BTreeMap<String, String>],
) -> Result<Option<Assignment>, VerifierError> {
    for attributes in cases {
        let map: HashMap<String, String> = attributes
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let context = AttributeBasedContext::new(map);
        if let Ok(assignment) = from_context(&ob.spec, &context)
            && discharges(statute, ob, &assignment, &context)
        {
            return Ok(Some(assignment));
        }
    }
    solver_witness(statute, ob)
}

#[cfg(feature = "smt-solver")]
fn solver_witness(statute: &Statute, ob: &Obligation) -> Result<Option<Assignment>, VerifierError> {
    use legalis_formal::engine::{Engines, ObligationKind, ProveOptions, prove};
    let options = ProveOptions::new()
        .with_kinds(&[ObligationKind::CanApply])
        .with_engines(Engines::available().with_kernel(false))
        .with_certify_cases(false);
    let Ok(report) = prove(std::slice::from_ref(statute), &options) else {
        return Ok(None);
    };
    for result in report.results() {
        if let Some(case) = result.witness() {
            if let Ok(assignment) = from_context(&ob.spec, case)
                && discharges(statute, ob, &assignment, case)
            {
                return Ok(Some(assignment));
            }
        } else if matches!(result.trust(), legalis_core::formal::Trust::SolverReported) {
            return Err(VerifierError::invalid_input(format!(
                "the solver reports that no case exists in which statute {:?} applies",
                statute.id
            )));
        }
    }
    Ok(None)
}

#[cfg(not(feature = "smt-solver"))]
fn solver_witness(
    _statute: &Statute,
    _ob: &Obligation,
) -> Result<Option<Assignment>, VerifierError> {
    Ok(None)
}

/// Text from a statute (an id, a title, a fact name) made safe for a
/// comment of any of the targets: ASCII letters, digits, space and
/// `_ - . , : / [ ] = < > + ' ( )` only, everything else a `?`. No comment
/// delimiter of Coq, Isabelle, ACL2, PVS or Lean (`*)`, `(*`, `|#`, `%`,
/// `-/`, a line break) can be formed from these.
pub(crate) fn comment_safe(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(200)
        .map(|c| {
            if c.is_ascii_alphanumeric() || " _-.,:/[]=<>+'()".contains(c) {
                c
            } else {
                '?'
            }
        })
        .collect();
    // A Lean block comment ends with `-/`; `/` after `-` is the only
    // dangerous pair left.
    while out.contains("-/") {
        out = out.replace("-/", "-?");
    }
    out
}

/// The name of a statute's module, theory or book: `statute_`, the id with
/// every character other than an ASCII letter or digit as `_` (at most 64),
/// and the first 8 hexadecimal digits of the SHA-256 of the id, so ids that
/// differ only in punctuation get different names.
pub(crate) fn module_name(id: &str) -> String {
    let stem: String = id
        .chars()
        .filter(|c| c.is_ascii())
        .take(64)
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let digest = legalis_crypto::hash::sha256(id.as_bytes()).to_hex();
    format!("statute_{stem}_{}", &digest[..8])
}
