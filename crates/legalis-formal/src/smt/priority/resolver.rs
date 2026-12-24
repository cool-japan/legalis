//! The resolver: which statutes conflict on a case or a class of cases,
//! how they compare, and the stratified loop over each group.

use legalis_core::applicability::{Applicability, assess};
use legalis_core::{EvaluationContext, Statute};

use crate::smt::{Finding, Requirement, SmtAnswer, SmtChecker, SmtEngine, SmtError};

use super::answer::{
    Comparison, ComponentResolution, DerivedSpecificity, Fate, Optimality, Outcome, Principle,
    PriorityAnswer, Resolution, SpecificityRelation, Stage, StallCause, Stalled, Undecided, Yield,
};
use super::enumerate::exhaust;
use super::options::{PriorityOptions, SpecificityMode};
use super::order::{Pair, precedence, strata};
use super::stratified::{Budget, Component, Halt, optimise};

/// Resolves conflicts between statutes with opposite effects
/// ([`legalis_core::formal::EffectSpec::opposes`]) by lex superior, then
/// lex specialis, then lex posterior. The statutes are lowered once,
/// together.
///
/// ```
/// use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
/// use std::collections::HashMap;
/// use legalis_formal::smt::SmtEngine;
/// use legalis_formal::smt::priority::{Fate, PriorityOptions, PriorityResolver, Principle};
///
/// let general = Statute::new("general", "General", Effect::new(EffectType::Grant, "permit"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
/// let special = Statute::new("special", "Special", Effect::new(EffectType::Revoke, "permit"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
///     .with_precondition(Condition::has_attribute("convicted"));
/// let resolver = PriorityResolver::new(&[general, special], SmtEngine::default()).unwrap();
/// let case = AttributeBasedContext::new(HashMap::from([
///     ("age".to_string(), "30".to_string()),
///     ("convicted".to_string(), "yes".to_string()),
/// ]));
/// let answer = resolver.resolve_case(&case, &PriorityOptions::default()).unwrap();
/// let resolution = answer.resolution().unwrap();
/// // Only the general rule yields, to the special one, by lex specialis.
/// let Some(Fate::Yields(to)) = resolution.fate(0) else { panic!() };
/// assert_eq!((to[0].to(), to[0].principle()), (1, Principle::Specialis));
/// assert_eq!(resolution.fate(1), Some(&Fate::Prevails));
/// assert!(answer.is_established());
/// ```
#[derive(Debug, Clone)]
pub struct PriorityResolver {
    checker: SmtChecker,
    opponents: Vec<Vec<usize>>,
}

/// What resolving a set of conflicting statutes gives, before it is put
/// into an answer.
struct Resolved {
    outcome: Outcome,
}

impl PriorityResolver {
    /// Lowers `statutes` and finds which pairs have opposite effects.
    ///
    /// # Errors
    ///
    /// [`SmtError::Formal`] when lowering fails.
    pub fn new(statutes: &[Statute], engine: SmtEngine) -> Result<Self, SmtError> {
        Ok(Self::from_checker(SmtChecker::new(statutes, engine)?))
    }

    /// A resolver over the statutes of `checker`.
    #[must_use]
    pub fn from_checker(checker: SmtChecker) -> Self {
        let specs = checker.spec().statutes();
        let opponents = specs
            .iter()
            .enumerate()
            .map(|(i, a)| {
                specs
                    .iter()
                    .enumerate()
                    .filter(|(j, b)| *j != i && a.effect().opposes(b.effect()))
                    .map(|(j, _)| j)
                    .collect()
            })
            .collect();
        Self { checker, opponents }
    }

    /// The checker the questions are asked with.
    #[must_use]
    pub fn checker(&self) -> &SmtChecker {
        &self.checker
    }

    /// The statutes whose effects are opposite to that of `statute`.
    #[must_use]
    pub fn opponents(&self, statute: usize) -> &[usize] {
        self.opponents.get(statute).map_or(&[], Vec::as_slice)
    }

    fn statute_count(&self) -> usize {
        self.checker.statutes().len()
    }

    /// Compares the derived specificity of two statutes: is every case in
    /// which one applies a case in which the other applies? Two questions
    /// to the solver; a case is replayed, a "no case" is the solver's
    /// word (see [`DerivedSpecificity::rests_on_solver`]).
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for a position out of range.
    pub fn derived_specificity(
        &self,
        first: usize,
        second: usize,
    ) -> Result<DerivedSpecificity, SmtError> {
        let within = |inner: usize, outer: usize| {
            self.checker.ask(&[
                Requirement::Applies { statute: inner },
                Requirement::NotApplies { statute: outer },
            ])
        };
        let (a, b) = (within(first, second)?, within(second, first)?);
        let undecided = |x: &SmtAnswer| match x.finding() {
            Finding::Unknown(r) => Some(r.to_string()),
            Finding::Unsupported(r) => Some(r.clone()),
            Finding::Case(_) | Finding::NoCase(_) => None,
        };
        let relation = match (a.finding(), b.finding()) {
            _ if undecided(&a).is_some() || undecided(&b).is_some() => {
                SpecificityRelation::Undecided {
                    reason: undecided(&a).or_else(|| undecided(&b)).unwrap_or_default(),
                }
            }
            (Finding::NoCase(_), Finding::Case(_)) => SpecificityRelation::MoreSpecific {
                narrower: first,
                wider: second,
            },
            (Finding::Case(_), Finding::NoCase(_)) => SpecificityRelation::MoreSpecific {
                narrower: second,
                wider: first,
            },
            (Finding::NoCase(_), Finding::NoCase(_)) => SpecificityRelation::Equivalent,
            _ => SpecificityRelation::Incomparable,
        };
        Ok(DerivedSpecificity::new(first, second, a, b, relation))
    }

    /// Resolves the conflicts on one case: every statute is assessed by
    /// the ordinary evaluator on `case`; the statutes that apply and
    /// oppose another that applies are resolved. If a statute the case
    /// does not decide opposes one that applies or is undetermined, the
    /// outcome is [`Outcome::Undetermined`].
    ///
    /// # Errors
    ///
    /// [`SmtError`] when a question about the derived specificity cannot
    /// be asked.
    pub fn resolve_case<C: EvaluationContext + ?Sized>(
        &self,
        case: &C,
        options: &PriorityOptions,
    ) -> Result<PriorityAnswer, SmtError> {
        let applicability: Vec<Applicability> = self
            .checker
            .statutes()
            .iter()
            .map(|s| assess(s, case))
            .collect();
        let in_play = |i: usize| {
            applicability
                .get(i)
                .is_some_and(|a| a.applies() || a.is_undetermined())
        };
        let undecided: Vec<Undecided> = applicability
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                let Applicability::Undetermined(reasons) = a else {
                    return None;
                };
                let opposes: Vec<usize> = self
                    .opponents(i)
                    .iter()
                    .copied()
                    .filter(|j| in_play(*j))
                    .collect();
                (!opposes.is_empty()).then(|| Undecided::new(i, reasons.clone(), opposes))
            })
            .collect();
        if !undecided.is_empty() {
            return Ok(PriorityAnswer::new(
                Outcome::Undetermined(undecided),
                applicability,
                None,
                None,
                options.specificity(),
                0,
            ));
        }
        let applying: Vec<usize> = (0..applicability.len())
            .filter(|i| applicability.get(*i).is_some_and(Applicability::applies))
            .collect();
        let mut budget = Budget::new(options.max_solves());
        let resolved = self.resolve_among(&applying, options, &mut budget)?;
        Ok(PriorityAnswer::new(
            resolved.outcome,
            applicability,
            None,
            None,
            options.specificity(),
            budget.used(),
        ))
    }

    /// Resolves the conflicts among `competing` on a class of cases: the
    /// solver looks for a case that meets `class` and in which every
    /// competing statute applies; the case is replayed through the
    /// evaluator. The resolution among the competing statutes depends only
    /// on their standing and their effects, so it holds in every case of
    /// the class in which they all apply. Statutes outside `competing`
    /// are not considered. If the solver reports that no such case exists,
    /// the outcome is [`Outcome::NoCase`].
    ///
    /// # Errors
    ///
    /// [`SmtError`] for a position out of range in `competing` or `class`.
    pub fn resolve_class(
        &self,
        competing: &[usize],
        class: &[Requirement],
        options: &PriorityOptions,
    ) -> Result<PriorityAnswer, SmtError> {
        let mut rules = competing.to_vec();
        rules.sort_unstable();
        rules.dedup();
        if let Some(&index) = rules.iter().find(|i| **i >= self.statute_count()) {
            return Err(SmtError::NoStatute { index });
        }
        let mut requirements = class.to_vec();
        requirements.extend(rules.iter().map(|s| Requirement::Applies { statute: *s }));
        let mut budget = Budget::new(options.max_solves());
        let mode = options.specificity();
        let stalled = |cause: StallCause| {
            Outcome::Unknown(Stalled::new(
                cause,
                Stage::Class,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ))
        };
        if let Err(cause) = budget.check() {
            return Ok(PriorityAnswer::new(
                stalled(cause),
                Vec::new(),
                None,
                None,
                mode,
                0,
            ));
        }
        let found = self.checker.ask(&requirements)?;
        budget.charge(found.solves());
        let witness = match found.finding() {
            Finding::Case(w) => w.clone(),
            Finding::NoCase(_) => {
                let solves = budget.used();
                return Ok(PriorityAnswer::new(
                    Outcome::NoCase(Box::new(found.clone())),
                    Vec::new(),
                    None,
                    Some(found),
                    mode,
                    solves,
                ));
            }
            Finding::Unknown(r) => {
                let (outcome, solves) = (stalled(StallCause::Solver(r.clone())), budget.used());
                return Ok(PriorityAnswer::new(
                    outcome,
                    Vec::new(),
                    None,
                    Some(found),
                    mode,
                    solves,
                ));
            }
            Finding::Unsupported(r) => {
                let outcome = stalled(StallCause::Unsupported { detail: r.clone() });
                let solves = budget.used();
                return Ok(PriorityAnswer::new(
                    outcome,
                    Vec::new(),
                    None,
                    Some(found),
                    mode,
                    solves,
                ));
            }
        };
        let applicability: Vec<Applicability> = self
            .checker
            .statutes()
            .iter()
            .map(|s| assess(s, witness.case()))
            .collect();
        // The witness was replayed by the checker; it is replayed once more
        // here, for the statutes this answer is about.
        let all_apply = rules
            .iter()
            .all(|r| applicability.get(*r).is_some_and(Applicability::applies));
        let outcome = if all_apply {
            self.resolve_among(&rules, options, &mut budget)?.outcome
        } else {
            stalled(StallCause::Disagreement {
                detail: "a competing statute does not apply on the witness".to_string(),
            })
        };
        let solves = budget.used();
        Ok(PriorityAnswer::new(
            outcome,
            applicability,
            Some(witness),
            Some(found),
            mode,
            solves,
        ))
    }

    /// Compares every conflicting pair among `applying` and runs the loop
    /// on each group connected by conflicts.
    fn resolve_among(
        &self,
        applying: &[usize],
        options: &PriorityOptions,
        budget: &mut Budget,
    ) -> Result<Resolved, SmtError> {
        let specs = self.checker.spec().statutes();
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for (x, a) in applying.iter().enumerate() {
            for b in applying.iter().skip(x + 1) {
                if self.opponents(*a).contains(b) {
                    edges.push(((*a).min(*b), (*a).max(*b)));
                }
            }
        }
        // Comparisons.
        let mut comparisons: Vec<Comparison> = Vec::with_capacity(edges.len());
        for (a, b) in &edges {
            let (Some(sa), Some(sb)) = (specs.get(*a), specs.get(*b)) else {
                return Err(SmtError::NoStatute { index: *b });
            };
            let (sa, sb) = (sa.standing(), sb.standing());
            let derived = if options.specificity() == SpecificityMode::Derived
                && sa.rank() == sb.rank()
            {
                if let Err(cause) = budget.check() {
                    return Ok(self.stall(
                        cause,
                        Stage::Specificity {
                            first: *a,
                            second: *b,
                        },
                        comparisons,
                    ));
                }
                let d = self.derived_specificity(*a, *b)?;
                budget.charge(d.first_within_second().solves() + d.second_within_first().solves());
                if let SpecificityRelation::Undecided { reason } = d.relation() {
                    let cause = StallCause::Unsupported {
                        detail: format!("the derived specificity was not decided: {reason}"),
                    };
                    let cause = match d
                        .first_within_second()
                        .unknown()
                        .or_else(|| d.second_within_first().unknown())
                    {
                        Some(r) => StallCause::Solver(r.clone()),
                        None => cause,
                    };
                    return Ok(self.stall(
                        cause,
                        Stage::Specificity {
                            first: *a,
                            second: *b,
                        },
                        comparisons,
                    ));
                }
                Some(d)
            } else {
                None
            };
            let p = precedence(
                (*a, sa),
                (*b, sb),
                options.specificity(),
                derived.as_ref().map(DerivedSpecificity::relation),
            );
            comparisons.push(Comparison::new(*a, *b, p, derived));
        }
        // Groups connected by conflicts.
        let groups = groups(applying, &edges);
        let mut settled: Vec<ComponentResolution> = Vec::new();
        let mut fates: Vec<(usize, Fate)> = Vec::new();
        for rules in groups {
            let local = |s: usize| rules.iter().position(|r| *r == s);
            let pairs: Vec<Pair> = comparisons
                .iter()
                .filter_map(|c| {
                    let (la, lb) = (local(c.first())?, local(c.second())?);
                    let decided = c.winner().and_then(|(w, p)| local(w).map(|lw| (lw, p)));
                    Some((la, lb, decided))
                })
                .collect();
            let layered = match strata(&rules, &pairs) {
                Ok(s) => s,
                Err(reason) => {
                    for r in &rules {
                        fates.push((
                            *r,
                            Fate::Unordered {
                                reason: reason.clone(),
                            },
                        ));
                    }
                    settled.push(ComponentResolution::new(
                        rules.clone(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        None,
                    ));
                    continue;
                }
            };
            let component = Component {
                rules: rules.len(),
                edges: pairs.iter().map(|(a, b, _)| (*a, *b)).collect(),
                strata: layered,
            };
            let global = |l: usize| rules.get(l).copied().unwrap_or(l);
            let optimum = match optimise(self.checker.engine(), &component, budget) {
                Ok(o) => o,
                Err(halt) => {
                    let (cause, stage) = match halt {
                        Halt::Stratum {
                            stratum,
                            lower,
                            upper,
                            cause,
                        } => (
                            cause,
                            Stage::Stratum {
                                rules: rules.clone(),
                                stratum,
                                lower,
                                upper,
                            },
                        ),
                        Halt::Probe { rule, cause } => (
                            cause,
                            Stage::Probe {
                                statute: global(rule),
                            },
                        ),
                    };
                    return Ok(Resolved {
                        outcome: Outcome::Unknown(Stalled::new(
                            cause,
                            stage,
                            comparisons,
                            settled,
                            fates,
                        )),
                    });
                }
            };
            let optimality = match exhaust(&component, options.max_enumerated()) {
                Some(ex) if ex.best == optimum.best && ex.forced == optimum.forced => {
                    Optimality::Enumerated
                }
                Some(ex) => {
                    let cause = StallCause::Disagreement {
                        detail: format!(
                            "enumeration finds best counts {:?} and forced choices {:?}; \
                             the solver loop found {:?} and {:?}",
                            ex.best, ex.forced, optimum.best, optimum.forced
                        ),
                    };
                    return Ok(Resolved {
                        outcome: Outcome::Unknown(Stalled::new(
                            cause,
                            Stage::CrossCheck { rules },
                            comparisons,
                            settled,
                            fates,
                        )),
                    });
                }
                None => Optimality::SolverReported,
            };
            for (l, r) in rules.iter().enumerate() {
                fates.push((*r, fate(l, &pairs, &optimum.forced, &rules)));
            }
            let kept = rules
                .iter()
                .zip(&optimum.kept)
                .filter(|(_, k)| **k)
                .map(|(r, _)| *r)
                .collect();
            let strata_global = component
                .strata
                .iter()
                .map(|s| s.iter().map(|l| global(*l)).collect())
                .collect();
            settled.push(ComponentResolution::new(
                rules.clone(),
                strata_global,
                optimum.best,
                kept,
                Some(optimality),
            ));
        }
        fates.sort_by_key(|(s, _)| *s);
        Ok(Resolved {
            outcome: Outcome::Resolved(Resolution::new(comparisons, settled, fates)),
        })
    }

    fn stall(&self, cause: StallCause, stage: Stage, comparisons: Vec<Comparison>) -> Resolved {
        Resolved {
            outcome: Outcome::Unknown(Stalled::new(
                cause,
                stage,
                comparisons,
                Vec::new(),
                Vec::new(),
            )),
        }
    }
}

/// The groups of `applying` connected by `edges`, each sorted, in order
/// of their first statute; statutes in no edge are left out.
fn groups(applying: &[usize], edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..applying.len()).collect();
    let pos = |s: usize| applying.iter().position(|a| *a == s);
    let root = |parent: &[usize], mut x: usize| {
        while let Some(&p) = parent.get(x) {
            if p == x {
                break;
            }
            x = p;
        }
        x
    };
    let mut touched = vec![false; applying.len()];
    for (a, b) in edges {
        let (Some(pa), Some(pb)) = (pos(*a), pos(*b)) else {
            continue;
        };
        for p in [pa, pb] {
            if let Some(t) = touched.get_mut(p) {
                *t = true;
            }
        }
        let (ra, rb) = (root(&parent, pa), root(&parent, pb));
        if ra != rb {
            let (lo, hi) = (ra.min(rb), ra.max(rb));
            if let Some(slot) = parent.get_mut(hi) {
                *slot = lo;
            }
        }
    }
    let mut out: Vec<(usize, Vec<usize>)> = Vec::new();
    for (p, s) in applying.iter().enumerate() {
        if !touched.get(p).copied().unwrap_or(false) {
            continue;
        }
        let r = root(&parent, p);
        match out.iter_mut().find(|(root, _)| *root == r) {
            Some((_, list)) => list.push(*s),
            None => out.push((r, vec![*s])),
        }
    }
    out.into_iter().map(|(_, list)| list).collect()
}

/// The fate of local rule `l`.
pub(crate) fn fate(l: usize, pairs: &[Pair], forced: &[Option<bool>], rules: &[usize]) -> Fate {
    let global = |x: usize| rules.get(x).copied().unwrap_or(x);
    let mut higher: Vec<(usize, Principle)> = Vec::new();
    let mut tied: Vec<usize> = Vec::new();
    for (a, b, decided) in pairs {
        let other = if *a == l {
            *b
        } else if *b == l {
            *a
        } else {
            continue;
        };
        match decided {
            Some((w, p)) if *w == other => higher.push((other, *p)),
            Some(_) => {}
            None => tied.push(other),
        }
    }
    let status = |x: usize| forced.get(x).copied().flatten();
    let mut tied_with: Vec<usize> = tied.iter().map(|t| global(*t)).collect();
    tied_with.sort_unstable();
    // An opponent that every best resolution sets aside with no opponent
    // of higher priority left standing: set aside by count.
    let by_count = |x: usize| {
        status(x) == Some(false)
            && !pairs.iter().any(|(a, b, decided)| {
                let other = if *a == x {
                    *b
                } else if *b == x {
                    *a
                } else {
                    return false;
                };
                matches!(decided, Some((w, _)) if *w == other) && status(other) != Some(false)
            })
    };
    match status(l) {
        Some(true) => {
            let mut set_aside: Vec<usize> = pairs
                .iter()
                .filter_map(|(a, b, decided)| {
                    let other = if *a == l {
                        *b
                    } else if *b == l {
                        *a
                    } else {
                        return None;
                    };
                    let below = matches!(decided, Some((w, _)) if *w == l);
                    (!below && by_count(other)).then(|| global(other))
                })
                .collect();
            set_aside.sort_unstable();
            set_aside.dedup();
            if set_aside.is_empty() {
                Fate::Prevails
            } else {
                Fate::PrevailsByCount { set_aside }
            }
        }
        Some(false) => {
            let mut yields: Vec<Yield> = higher
                .iter()
                .filter(|(h, _)| status(*h) != Some(false))
                .map(|(h, p)| Yield::new(global(*h), *p, status(*h) == Some(true)))
                .collect();
            yields.sort_by_key(|y| y.to());
            if yields.is_empty() {
                Fate::SetAsideByCount { tied_with }
            } else {
                Fate::Yields(yields)
            }
        }
        None => {
            let mut undecided_above: Vec<usize> = higher
                .iter()
                .filter(|(h, _)| status(*h).is_none())
                .map(|(h, _)| global(*h))
                .collect();
            undecided_above.sort_unstable();
            Fate::Unresolved {
                tied_with,
                undecided_above,
            }
        }
    }
}
