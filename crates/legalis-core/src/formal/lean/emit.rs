//! From a [`FormalSpec`] to Lean source in the Core profile.
//!
//! Every formula of the specification is printed by one rule per node,
//! without recursion (the formula pool is processed in its own order, which
//! puts every operand before the node that uses it). A node that several
//! readings share and that is not tiny gets a definition of its own
//! (`f<n>`), so a hash-consed specification is never written out
//! exponentially; every definition is measured against the limits of the
//! profile before any text is produced.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::error::LeanError;
use super::mangle::{comment, mangle, slug};
use super::model::{
    LeanBinder, LeanDefinition, LeanException, LeanModule, LeanPair, LeanSort, LeanStatute,
};
use super::profile::{self, MAX_DEFINITION_CHAIN, MAX_NUMERAL, ProfileLimits};
use crate::formal::{
    FORMAL_VERSION, FactId, FormalError, FormalSpec, Formula, FormulaId, Int, Origin, Rel, Sort,
};

/// The version of the Lean Core profile this emitter writes. It changes
/// whenever the grammar or the encoding of facts changes.
pub const LEAN_PROFILE_VERSION: u32 = 1;

/// The namespace used when none is asked for.
pub const DEFAULT_NAMESPACE: &str = "Legalis.Spec";

/// A shared node whose printed form has fewer operators than this is
/// repeated rather than given a definition of its own.
const SHARE_MIN_OPERATORS: u64 = 3;

/// Words Lean reads as keywords or sorts; never a namespace component.
const KEYWORDS: &[&str] = &[
    "namespace",
    "end",
    "def",
    "theorem",
    "fun",
    "let",
    "have",
    "show",
    "in",
    "at",
    "from",
    "Type",
    "Prop",
    "Sort",
    "True",
    "False",
    "forall",
    "exists",
    "deriving",
    "true",
    "false",
];

/// Namespaces of the prelude; never the first component of a module
/// namespace.
const PRELUDE_ROOTS: &[&str] = &[
    "Nat",
    "Bool",
    "String",
    "Char",
    "Eq",
    "And",
    "Or",
    "Not",
    "Iff",
    "Exists",
    "Decidable",
    "List",
    "Option",
    "Prod",
    "Unit",
    "PUnit",
    "HEq",
    "Subtype",
    "Sum",
    "Fin",
    "Int",
];

/// Options of [`emit`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeanOptions {
    namespace: String,
    limits: ProfileLimits,
}

impl Default for LeanOptions {
    fn default() -> Self {
        Self {
            namespace: DEFAULT_NAMESPACE.to_string(),
            limits: ProfileLimits::default(),
        }
    }
}

impl LeanOptions {
    /// The default options: namespace [`DEFAULT_NAMESPACE`], the default
    /// limits of the profile.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The namespace.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The limits every emitted declaration is held to.
    #[must_use]
    pub fn limits(&self) -> ProfileLimits {
        self.limits
    }

    /// The same options with another namespace: dot-separated components,
    /// each an ASCII letter followed by ASCII letters, digits and `_`,
    /// none a keyword or forbidden word, and nothing under
    /// [`profile::RESERVED_NAMESPACE`].
    ///
    /// # Errors
    ///
    /// [`LeanError::InvalidNamespace`].
    pub fn with_namespace(mut self, namespace: &str) -> Result<Self, LeanError> {
        let refuse = |reason: &str| LeanError::InvalidNamespace {
            namespace: namespace.to_string(),
            reason: reason.to_string(),
        };
        if namespace.is_empty() || namespace.len() > 200 {
            return Err(refuse("it must have between 1 and 200 characters"));
        }
        // A statute namespace and a definition name follow it.
        if namespace.split('.').count() + 2 > profile::MAX_NAME_PARTS {
            return Err(refuse("it has too many components"));
        }
        for part in namespace.split('.') {
            let mut chars = part.chars();
            let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
            if !first_ok || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(refuse(
                    "each component must be an ASCII letter followed by letters, digits or _",
                ));
            }
            if KEYWORDS.contains(&part) || profile::FORBIDDEN_WORDS.contains(&part) {
                return Err(refuse("a component is a keyword or a forbidden word"));
            }
        }
        if namespace
            .split('.')
            .next()
            .is_some_and(|first| PRELUDE_ROOTS.contains(&first))
        {
            return Err(refuse(
                "the namespace would be inside a namespace of the prelude",
            ));
        }
        let reserved = profile::RESERVED_NAMESPACE;
        if namespace == reserved || namespace.starts_with(&format!("{reserved}.")) {
            return Err(refuse(
                "the namespace is reserved for the kernel-built lemmas",
            ));
        }
        profile::check_word(namespace, 1).map_err(|v| refuse(&v.to_string()))?;
        self.namespace = namespace.to_string();
        Ok(self)
    }

    /// The same options with other limits (they cannot be raised above
    /// the ceilings of [`ProfileLimits`]).
    #[must_use]
    pub fn with_limits(mut self, limits: ProfileLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// The body of a definition: one formula, or the conjunction of several
/// (a domain definition).
enum Body {
    One(FormulaId),
    All(Vec<FormulaId>),
}

impl Body {
    fn formulas(&self) -> Vec<FormulaId> {
        match self {
            Self::One(f) => vec![*f],
            Self::All(v) => v.clone(),
        }
    }
}

struct DefPlan {
    local: String,
    doc: String,
    body: Body,
}

struct StatutePlan {
    index: usize,
    namespace: String,
    binders: Vec<FactId>,
    defs: Vec<DefPlan>,
}

/// What the emitter knows about each node of the pool.
struct Analysis {
    aux: Vec<bool>,
    /// Operators of the inline text of the node.
    cost: Vec<u64>,
    /// Bracket depth of the inline text of the node.
    nest: Vec<u64>,
    /// Definitions below the inline text of the node.
    chain: Vec<usize>,
    /// The facts of an auxiliary node, in order.
    facts: BTreeMap<usize, Vec<FactId>>,
}

fn children(node: &Formula) -> &[FormulaId] {
    match node {
        Formula::Not(a) => std::slice::from_ref(a),
        Formula::And(v) | Formula::Or(v) => v,
        _ => &[],
    }
}

fn is_atom(node: Option<&Formula>) -> bool {
    matches!(
        node,
        Some(Formula::Linear { .. } | Formula::IsSymbol { .. })
    )
}

fn out_of_range() -> LeanError {
    LeanError::Formal(FormalError::Malformed {
        detail: "a formula refers to a node out of range".to_string(),
    })
}

/// Writes `spec` in the Lean Core profile.
///
/// For each statute the module has a namespace `s_<mangled id>` with
/// these definitions, all over the same binders (the facts the statute's
/// readings depend on, and the facts the domain formulas tie to them):
/// `domain`, `in_force_holds` / `in_force_fails`, `pre<i>_holds` /
/// `pre<i>_fails` per precondition, `exc<i>_holds` / `exc<i>_fails` per
/// exception, and `applies` / `fails`. Each pair is the three-valued
/// reading of [`crate::formal::Pair`]: `holds` is true exactly where the
/// evaluator answers `true`, `fails` exactly where it answers `false`;
/// where neither is, the evaluator reports an error.
///
/// # Errors
///
/// [`LeanError::Formal`] when the specification is not well formed,
/// [`LeanError::Unsupported`] for a construct outside the profile,
/// [`LeanError::NumeralOutOfRange`], [`LeanError::LimitExceeded`] and
/// [`LeanError::DuplicateName`] as named, and [`LeanError::Profile`] if the
/// text produced fails the screen (a defect of the emitter).
pub fn emit(spec: &FormalSpec, options: &LeanOptions) -> Result<LeanModule, LeanError> {
    spec.validate()?;
    let ns = options.namespace.clone();
    let plans = plan_statutes(spec)?;
    let analysis = analyse(spec, &plans)?;
    let binders = make_binders(spec, &plans, &analysis)?;
    let printer = Printer {
        spec,
        analysis: &analysis,
        binders: &binders,
        namespace: &ns,
    };
    let limits = options.limits;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut claim = |name: &str| -> Result<(), LeanError> {
        if seen.insert(name.to_string()) {
            Ok(())
        } else {
            Err(LeanError::DuplicateName {
                name: name.to_string(),
            })
        }
    };

    // Measure every declaration before writing any text.
    let mut auxiliaries = Vec::new();
    for (index, facts) in &analysis.facts {
        let local = format!("f{index}");
        let name = format!("{ns}.{local}");
        claim(&name)?;
        let cost = analysis
            .cost
            .get(*index)
            .copied()
            .ok_or_else(out_of_range)?;
        let nest = analysis
            .nest
            .get(*index)
            .copied()
            .ok_or_else(out_of_range)?;
        let chain = 1 + analysis
            .chain
            .get(*index)
            .copied()
            .ok_or_else(out_of_range)?;
        check_limits(&name, facts.len(), cost, nest, chain, &limits)?;
        auxiliaries.push(LeanDefinition {
            name,
            relative: local,
            binders: facts.clone(),
            formulas: vec![FormulaId(*index as u32)],
            chain,
        });
    }
    let mut statutes = Vec::with_capacity(plans.len());
    for plan in &plans {
        claim(&plan.namespace)?;
        let mut defs = Vec::with_capacity(plan.defs.len());
        for d in &plan.defs {
            let name = format!("{ns}.{}.{}", plan.namespace, d.local);
            claim(&name)?;
            let (cost, nest, chain) = printer.measure(&d.body)?;
            check_limits(&name, plan.binders.len(), cost, nest, 1 + chain, &limits)?;
            defs.push(LeanDefinition {
                name,
                relative: format!("{}.{}", plan.namespace, d.local),
                binders: plan.binders.clone(),
                formulas: d.body.formulas(),
                chain: 1 + chain,
            });
        }
        statutes.push(assemble_statute(
            spec,
            plan,
            format!("{ns}.{}", plan.namespace),
            defs,
        )?);
    }

    // Write the text.
    let mut text = header(spec, &plans, &binders);
    let _ = writeln!(text, "namespace {ns}\n");
    for def in &auxiliaries {
        let index = def.formulas.first().map(|f| f.index()).unwrap_or_default();
        let doc = format!(
            "A part of the readings below that several of them share (formula node {index})."
        );
        let body = printer.inline(index)?;
        write_def(
            &mut text,
            &doc,
            &def.relative,
            &def.binders,
            &binders,
            &body,
        );
    }
    for (plan, statute) in plans.iter().zip(&statutes) {
        let _ = writeln!(text, "namespace {}\n", plan.namespace);
        for (d, def) in plan.defs.iter().zip(statute.definitions()) {
            let body = printer.body(&d.body)?;
            write_def(&mut text, &d.doc, &d.local, &def.binders, &binders, &body);
        }
        let _ = writeln!(text, "end {}\n", plan.namespace);
    }
    let _ = writeln!(text, "end {ns}");
    profile::screen(&text, &limits).map_err(LeanError::Profile)?;
    Ok(LeanModule {
        text,
        namespace: ns,
        binders,
        auxiliaries,
        statutes,
    })
}

fn check_limits(
    name: &str,
    binders: usize,
    cost: u64,
    nest: u64,
    chain: usize,
    limits: &ProfileLimits,
) -> Result<(), LeanError> {
    let exceeded = |what: &str, found: u64, limit: u64| LeanError::LimitExceeded {
        declaration: name.to_string(),
        what: what.to_string(),
        found,
        limit,
    };
    let operators = cost.saturating_add(binders as u64);
    if operators > limits.max_operators() as u64 {
        return Err(exceeded(
            "operators and binders",
            operators,
            limits.max_operators() as u64,
        ));
    }
    // A binder is one bracket deep; the body is below none.
    let depth = nest.max(u64::from(binders > 0));
    if depth > limits.max_nesting() as u64 {
        return Err(exceeded(
            "bracket nesting",
            depth,
            limits.max_nesting() as u64,
        ));
    }
    if chain > MAX_DEFINITION_CHAIN {
        return Err(exceeded(
            "the chain of definitions",
            chain as u64,
            MAX_DEFINITION_CHAIN as u64,
        ));
    }
    Ok(())
}

fn write_def(
    text: &mut String,
    doc: &str,
    local: &str,
    facts: &[FactId],
    binders: &BTreeMap<FactId, LeanBinder>,
    body: &str,
) {
    let _ = write!(text, "/-- {} -/\ndef {local}", comment(doc));
    for fact in facts {
        if let Some(b) = binders.get(fact) {
            let _ = write!(text, " ({} : {})", b.name, b.sort.lean());
        }
    }
    let _ = writeln!(text, " : Prop :=\n  {body}\n");
}

fn plan_statutes(spec: &FormalSpec) -> Result<Vec<StatutePlan>, LeanError> {
    let pool = spec.formulas();
    let pair = |r| spec.pair(r).ok_or_else(out_of_range);
    let mut plans = Vec::with_capacity(spec.statutes().len());
    for (index, s) in spec.statutes().iter().enumerate() {
        let id = s.id();
        let title = s.meta().title();
        let mut defs = Vec::new();
        let mut push = |local: String, doc: String, f: FormulaId| {
            defs.push(DefPlan {
                local,
                doc,
                body: Body::One(f),
            });
        };
        let in_force = pair(s.in_force())?;
        push(
            "in_force_holds".to_string(),
            format!("Statute `{id}` is in force."),
            in_force.holds,
        );
        push(
            "in_force_fails".to_string(),
            format!("Statute `{id}` is not in force."),
            in_force.fails,
        );
        for (i, r) in s.preconditions().iter().enumerate() {
            let p = pair(*r)?;
            push(
                format!("pre{i}_holds"),
                format!("Precondition {i} of statute `{id}` is true."),
                p.holds,
            );
            push(
                format!("pre{i}_fails"),
                format!("Precondition {i} of statute `{id}` is false."),
                p.fails,
            );
        }
        for (i, e) in s.exceptions().iter().enumerate() {
            let p = pair(e.reading())?;
            let what = format!(
                "Exception `{}` of statute `{id}` ({})",
                e.id(),
                e.description()
            );
            push(format!("exc{i}_holds"), format!("{what} applies."), p.holds);
            push(
                format!("exc{i}_fails"),
                format!("{what} does not apply."),
                p.fails,
            );
        }
        push(
            "applies".to_string(),
            format!(
                "Statute `{id}`: {title}. True exactly where the evaluator answers that the statute applies."
            ),
            s.applies(),
        );
        push(
            "fails".to_string(),
            format!(
                "Statute `{id}`: {title}. True exactly where the evaluator answers that the statute does not apply; where neither this nor `applies` holds, the evaluator cannot decide."
            ),
            s.does_not_apply(),
        );
        // The binders: the facts of the readings, then the facts of every
        // domain formula that touches them, until nothing is added.
        let roots: Vec<FormulaId> = defs.iter().flat_map(|d| d.body.formulas()).collect();
        let mut facts = pool.facts_of(&roots)?;
        let mut domain: Vec<FormulaId> = Vec::new();
        let mut taken = vec![false; spec.domain().len()];
        loop {
            let mut grew = false;
            for (i, d) in spec.domain().iter().enumerate() {
                if taken.get(i).copied().unwrap_or(true) {
                    continue;
                }
                let of = pool.facts_of(&[d.formula()])?;
                if of.iter().any(|f| facts.contains(f)) {
                    facts.extend(of);
                    if let Some(t) = taken.get_mut(i) {
                        *t = true;
                    }
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        for (i, d) in spec.domain().iter().enumerate() {
            if taken.get(i).copied().unwrap_or(false) {
                domain.push(d.formula());
            }
        }
        let abouts: Vec<&str> = spec
            .domain()
            .iter()
            .zip(&taken)
            .filter(|(_, t)| **t)
            .map(|(d, _)| d.about())
            .collect();
        defs.insert(
            0,
            DefPlan {
                local: "domain".to_string(),
                doc: if abouts.is_empty() {
                    format!("Statute `{id}`: no domain formula concerns its facts.")
                } else {
                    format!(
                        "Statute `{id}`: what every case satisfies - {}.",
                        abouts.join("; ")
                    )
                },
                body: Body::All(domain),
            },
        );
        plans.push(StatutePlan {
            index,
            namespace: format!("s_{}", mangle(id)),
            binders: facts.into_iter().collect(),
            defs,
        });
    }
    Ok(plans)
}

fn assemble_statute(
    spec: &FormalSpec,
    plan: &StatutePlan,
    namespace: String,
    defs: Vec<LeanDefinition>,
) -> Result<LeanStatute, LeanError> {
    let s = spec.statutes().get(plan.index).ok_or_else(out_of_range)?;
    let mut defs = defs.into_iter();
    let mut next = || defs.next().ok_or_else(out_of_range);
    let domain = next()?;
    let in_force = LeanPair {
        holds: next()?,
        fails: next()?,
    };
    let mut preconditions = Vec::with_capacity(s.preconditions().len());
    for _ in s.preconditions() {
        preconditions.push(LeanPair {
            holds: next()?,
            fails: next()?,
        });
    }
    let mut exceptions = Vec::with_capacity(s.exceptions().len());
    for e in s.exceptions() {
        exceptions.push(LeanException {
            id: e.id().to_string(),
            pair: LeanPair {
                holds: next()?,
                fails: next()?,
            },
        });
    }
    let applicability = LeanPair {
        holds: next()?,
        fails: next()?,
    };
    Ok(LeanStatute {
        id: s.id().to_string(),
        namespace,
        binders: plan.binders.clone(),
        domain,
        applicability,
        in_force,
        preconditions,
        exceptions,
    })
}

fn analyse(spec: &FormalSpec, plans: &[StatutePlan]) -> Result<Analysis, LeanError> {
    let pool = spec.formulas();
    let nodes = pool.nodes();
    let n = nodes.len();
    let mut needed = vec![false; n];
    let mut refs = vec![0u32; n];
    for plan in plans {
        for d in &plan.defs {
            for f in d.body.formulas() {
                let slot = needed.get_mut(f.index()).ok_or_else(out_of_range)?;
                *slot = true;
                if let Some(r) = refs.get_mut(f.index()) {
                    *r = r.saturating_add(1);
                }
            }
        }
    }
    for i in (0..n).rev() {
        if !needed.get(i).copied().unwrap_or(false) {
            continue;
        }
        let node = nodes.get(i).ok_or_else(out_of_range)?;
        for c in children(node) {
            if c.index() >= i {
                return Err(out_of_range());
            }
            if let Some(slot) = needed.get_mut(c.index()) {
                *slot = true;
            }
            if let Some(r) = refs.get_mut(c.index()) {
                *r = r.saturating_add(1);
            }
        }
    }
    let mut aux = vec![false; n];
    let mut cost = vec![0u64; n];
    let mut nest = vec![0u64; n];
    let mut chain = vec![0usize; n];
    let mut facts: BTreeMap<usize, Vec<FactId>> = BTreeMap::new();
    for i in 0..n {
        if !needed.get(i).copied().unwrap_or(false) {
            continue;
        }
        let node = nodes.get(i).ok_or_else(out_of_range)?;
        // Cost, depth and chain of an operand as it is written in place.
        let operand = |c: &FormulaId| -> (u64, u64, usize) {
            let j = c.index();
            if aux.get(j).copied().unwrap_or(false) {
                let args = facts.get(&j).is_some_and(|v| !v.is_empty());
                (
                    u64::from(args),
                    u64::from(args),
                    chain.get(j).copied().unwrap_or(0) + 1,
                )
            } else {
                (
                    cost.get(j).copied().unwrap_or(0),
                    nest.get(j).copied().unwrap_or(0),
                    chain.get(j).copied().unwrap_or(0),
                )
            }
        };
        let (c, d, k, compound) = match node {
            Formula::True | Formula::False | Formula::Prop(_) => (0, 0, 0, false),
            Formula::Linear { .. } | Formula::IsSymbol { .. } => (1, 1, 0, false),
            Formula::Not(a) if is_atom(pool.node(*a)) => (1, 1, 0, false),
            Formula::Not(a) => {
                let (c, d, k) = operand(a);
                (c.saturating_add(2), d.saturating_add(1), k, true)
            }
            Formula::And(v) | Formula::Or(v) => {
                let mut c = v.len() as u64;
                let mut d = 0u64;
                let mut k = 0usize;
                for x in v {
                    let (xc, xd, xk) = operand(x);
                    c = c.saturating_add(xc);
                    d = d.max(xd);
                    k = k.max(xk);
                }
                (c, d.saturating_add(1), k, true)
            }
        };
        let (Some(cs), Some(ds), Some(ks)) = (cost.get_mut(i), nest.get_mut(i), chain.get_mut(i))
        else {
            return Err(out_of_range());
        };
        *cs = c;
        *ds = d;
        *ks = k;
        let shared = refs.get(i).copied().unwrap_or(0) >= 2;
        if compound && shared && c >= SHARE_MIN_OPERATORS {
            if let Some(a) = aux.get_mut(i) {
                *a = true;
            }
            let of = pool.facts_of(&[FormulaId(i as u32)])?;
            facts.insert(i, of.into_iter().collect());
        }
    }
    Ok(Analysis {
        aux,
        cost,
        nest,
        chain,
        facts,
    })
}

fn make_binders(
    spec: &FormalSpec,
    plans: &[StatutePlan],
    analysis: &Analysis,
) -> Result<BTreeMap<FactId, LeanBinder>, LeanError> {
    let mut used: BTreeSet<FactId> = BTreeSet::new();
    for plan in plans {
        used.extend(plan.binders.iter().copied());
    }
    for facts in analysis.facts.values() {
        used.extend(facts.iter().copied());
    }
    let schema = spec.schema();
    let mut out = BTreeMap::new();
    for fact in used {
        let f = schema.get(fact).ok_or_else(out_of_range)?;
        let hint = slug(f.name());
        let name = if hint.is_empty() {
            format!("x{}", fact.index())
        } else {
            format!("x{}_{hint}", fact.index())
        };
        let sort = match f.sort() {
            Sort::Prop => LeanSort::Prop,
            _ => LeanSort::Nat,
        };
        out.insert(
            fact,
            LeanBinder {
                fact,
                fact_name: f.name().to_string(),
                name,
                sort,
                offset: if sort == LeanSort::Nat {
                    f.lower()
                } else {
                    Int::ZERO
                },
            },
        );
    }
    Ok(out)
}

struct Printer<'a> {
    spec: &'a FormalSpec,
    analysis: &'a Analysis,
    binders: &'a BTreeMap<FactId, LeanBinder>,
    namespace: &'a str,
}

impl Printer<'_> {
    fn node(&self, i: usize) -> Result<&Formula, LeanError> {
        self.spec.formulas().nodes().get(i).ok_or_else(out_of_range)
    }

    fn is_aux(&self, i: usize) -> bool {
        self.analysis.aux.get(i).copied().unwrap_or(false)
    }

    /// Cost, depth and chain of a definition body.
    fn measure(&self, body: &Body) -> Result<(u64, u64, usize), LeanError> {
        let one = |f: FormulaId| -> Result<(u64, u64, usize), LeanError> {
            let i = f.index();
            if self.is_aux(i) {
                let args = self.analysis.facts.get(&i).is_some_and(|v| !v.is_empty());
                let k = self
                    .analysis
                    .chain
                    .get(i)
                    .copied()
                    .ok_or_else(out_of_range)?;
                Ok((u64::from(args), u64::from(args), k + 1))
            } else {
                Ok((
                    self.analysis
                        .cost
                        .get(i)
                        .copied()
                        .ok_or_else(out_of_range)?,
                    self.analysis
                        .nest
                        .get(i)
                        .copied()
                        .ok_or_else(out_of_range)?,
                    self.analysis
                        .chain
                        .get(i)
                        .copied()
                        .ok_or_else(out_of_range)?,
                ))
            }
        };
        match body {
            Body::One(f) => one(*f),
            Body::All(v) if v.is_empty() => Ok((0, 0, 0)),
            Body::All(v) if v.len() == 1 => v.first().map_or(Ok((0, 0, 0)), |f| one(*f)),
            Body::All(v) => {
                let mut c = v.len() as u64;
                let mut d = 0u64;
                let mut k = 0usize;
                for f in v {
                    let (fc, fd, fk) = one(*f)?;
                    c = c.saturating_add(fc);
                    d = d.max(fd);
                    k = k.max(fk);
                }
                Ok((c, d.saturating_add(1), k))
            }
        }
    }

    fn binder(&self, fact: FactId) -> Result<&LeanBinder, LeanError> {
        self.binders.get(&fact).ok_or_else(out_of_range)
    }

    /// An atom with its polarity (`positive` false prints its negation).
    fn atom(&self, node: &Formula, positive: bool) -> Result<String, LeanError> {
        let constant = |value: bool| if value { "True" } else { "False" }.to_string();
        let numeral = |b: &LeanBinder, value: i128| -> Result<Option<String>, LeanError> {
            let shifted =
                value
                    .checked_sub(b.offset.get())
                    .ok_or_else(|| LeanError::NumeralOutOfRange {
                        fact: b.fact_name.clone(),
                        value: value.to_string(),
                    })?;
            if shifted < 0 {
                return Ok(None);
            }
            if shifted > i128::from(MAX_NUMERAL) {
                return Err(LeanError::NumeralOutOfRange {
                    fact: b.fact_name.clone(),
                    value: shifted.to_string(),
                });
            }
            Ok(Some(shifted.to_string()))
        };
        let nat = |fact: FactId| -> Result<&LeanBinder, LeanError> {
            let b = self.binder(fact)?;
            if b.sort == LeanSort::Nat {
                Ok(b)
            } else {
                Err(LeanError::Formal(FormalError::Malformed {
                    detail: format!("a numeric atom over the proposition {}", b.fact_name),
                }))
            }
        };
        let truth = |value: bool| if value { "true" } else { "false" };
        match node {
            Formula::Linear { terms, rel, bound } => {
                let (fact, coefficient) = match terms.as_slice() {
                    [(fact, c)] => (*fact, *c),
                    _ => {
                        let names: Vec<&str> = terms
                            .iter()
                            .filter_map(|(f, _)| self.spec.schema().get(*f).map(|x| x.name()))
                            .collect();
                        return Err(LeanError::Unsupported {
                            construct: "a linear atom over several facts (it needs Nat.add)"
                                .to_string(),
                            detail: names.join(" + "),
                        });
                    }
                };
                let b = nat(fact)?;
                if coefficient != Int::new(1) {
                    return Err(LeanError::Unsupported {
                        construct: "a linear atom whose coefficient is not 1".to_string(),
                        detail: b.fact_name.clone(),
                    });
                }
                // A natural number is never below a negative bound.
                let Some(k) = numeral(b, bound.get())? else {
                    return Ok(constant(!positive));
                };
                Ok(match rel {
                    // x <= k  <=>  (k < x) = false
                    Rel::Le => format!("(Nat.blt {k} {} = {})", b.name, truth(!positive)),
                    Rel::Eq => format!("(Nat.beq {} {k} = {})", b.name, truth(positive)),
                })
            }
            Formula::IsSymbol { fact, code } => {
                let b = nat(*fact)?;
                Ok(format!("(Nat.beq {} {code} = {})", b.name, truth(positive)))
            }
            _ => Err(out_of_range()),
        }
    }

    /// The reference to an auxiliary definition.
    fn reference(&self, i: usize) -> Result<String, LeanError> {
        let facts = self.analysis.facts.get(&i).ok_or_else(out_of_range)?;
        if facts.is_empty() {
            return Ok(format!("{}.f{i}", self.namespace));
        }
        let mut out = format!("({}.f{i}", self.namespace);
        for f in facts {
            out.push(' ');
            out.push_str(&self.binder(*f)?.name);
        }
        out.push(')');
        Ok(out)
    }

    /// The text of node `index` written out in place, its shared operands
    /// referred to by name. Iterative: every node below `index` is printed
    /// once, in the order of the pool.
    fn inline(&self, index: usize) -> Result<String, LeanError> {
        let nodes = self.spec.formulas().nodes();
        let mut wanted = vec![false; index + 1];
        if let Some(w) = wanted.get_mut(index) {
            *w = true;
        }
        for i in (0..=index).rev() {
            if !wanted.get(i).copied().unwrap_or(false) || (i != index && self.is_aux(i)) {
                continue;
            }
            for c in children(self.node(i)?) {
                if let Some(w) = wanted.get_mut(c.index()) {
                    *w = true;
                }
            }
        }
        let mut texts: Vec<Option<String>> = vec![None; index + 1];
        for i in 0..=index {
            if !wanted.get(i).copied().unwrap_or(false) {
                continue;
            }
            if i != index && self.is_aux(i) {
                if let Some(t) = texts.get_mut(i) {
                    *t = Some(self.reference(i)?);
                }
                continue;
            }
            let node = nodes.get(i).ok_or_else(out_of_range)?;
            let of = |c: &FormulaId| -> Result<String, LeanError> {
                texts
                    .get(c.index())
                    .and_then(Clone::clone)
                    .ok_or_else(out_of_range)
            };
            let text = match node {
                Formula::True => "True".to_string(),
                Formula::False => "False".to_string(),
                Formula::Prop(f) => {
                    let b = self.binder(*f)?;
                    if b.sort != LeanSort::Prop {
                        return Err(LeanError::Formal(FormalError::Malformed {
                            detail: format!("the number {} used as a proposition", b.fact_name),
                        }));
                    }
                    b.name.clone()
                }
                Formula::Linear { .. } | Formula::IsSymbol { .. } => self.atom(node, true)?,
                Formula::Not(a) => {
                    let inner = self.node(a.index())?;
                    if is_atom(Some(inner)) {
                        self.atom(inner, false)?
                    } else {
                        format!("(¬ {})", of(a)?)
                    }
                }
                Formula::And(v) | Formula::Or(v) => {
                    let joint = if matches!(node, Formula::And(_)) {
                        " ∧ "
                    } else {
                        " ∨ "
                    };
                    let parts = v.iter().map(of).collect::<Result<Vec<_>, _>>()?;
                    format!("({})", parts.join(joint))
                }
            };
            if let Some(t) = texts.get_mut(i) {
                *t = Some(text);
            }
        }
        texts
            .get_mut(index)
            .and_then(Option::take)
            .ok_or_else(out_of_range)
    }

    /// The text of a definition body.
    fn body(&self, body: &Body) -> Result<String, LeanError> {
        let one = |f: FormulaId| {
            if self.is_aux(f.index()) {
                self.reference(f.index())
            } else {
                self.inline(f.index())
            }
        };
        match body {
            Body::One(f) => one(*f),
            Body::All(v) => match v.as_slice() {
                [] => Ok("True".to_string()),
                [f] => one(*f),
                many => {
                    let parts = many
                        .iter()
                        .map(|f| one(*f))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(format!("({})", parts.join(" ∧ ")))
                }
            },
        }
    }
}

fn origin_note(origin: &Origin) -> &'static str {
    match origin {
        Origin::NumberCell { .. } | Origin::FormulaCell { .. } => {
            "cell index: exactly that many cuts are at most the number"
        }
        Origin::AttributeSymbol { .. } => "symbol code: 0 for any other text",
        Origin::DateDay => "day number counted from 0001-01-01 = 1",
        _ => "",
    }
}

fn header(
    spec: &FormalSpec,
    plans: &[StatutePlan],
    binders: &BTreeMap<FactId, LeanBinder>,
) -> String {
    let mut h = String::new();
    let _ = writeln!(
        h,
        "/-\nThe formal reading of {} statute(s), written by legalis-core in the Lean Core\nprofile (profile version {LEAN_PROFILE_VERSION}, formal version {FORMAL_VERSION}). Generated text: do not edit.\n\nEach statute has a namespace with two definitions per reading: `..._holds`\n(`applies`) is true exactly where the evaluator answers true, `..._fails`\n(`fails`) exactly where it answers false; where neither is, it cannot decide.\nA binder of sort Nat holds the value of its fact minus the offset shown.\nThe upper bounds of the facts are not stated: a statement about every\nnatural number covers every case, and more.\n",
        spec.statutes().len()
    );
    let _ = writeln!(h, "Facts (binder : sort - fact - offset):");
    for b in binders.values() {
        let note = spec
            .schema()
            .get(b.fact)
            .map(|f| origin_note(f.origin()))
            .unwrap_or_default();
        let _ = writeln!(
            h,
            "  {} : {} - {} - offset {}{}{}",
            b.name,
            b.sort.lean(),
            comment(&b.fact_name),
            b.offset.get(),
            if note.is_empty() { "" } else { " - " },
            note
        );
    }
    let mut symbols = String::new();
    let mut cells = String::new();
    for b in binders.values() {
        let Some(f) = spec.schema().get(b.fact) else {
            continue;
        };
        if !f.symbols().is_empty() {
            let codes: Vec<String> = f
                .symbols()
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{} = {:?}", i + 1, comment(s)))
                .collect();
            let _ = writeln!(symbols, "  {}: {}", b.name, codes.join(", "));
        }
        if !f.cuts().is_empty() {
            let cuts: Vec<String> = f.cuts().iter().map(|c| format!("{:?}", c.get())).collect();
            let _ = writeln!(cells, "  {}: cuts {}", b.name, cuts.join(", "));
        }
    }
    if !symbols.is_empty() {
        let _ = writeln!(h, "\nSymbol tables (code = text):\n{symbols}");
    }
    if !cells.is_empty() {
        let _ = writeln!(h, "\nCells:\n{cells}");
    }
    if !spec.abstractions().is_empty() {
        let _ = writeln!(
            h,
            "\nAbstractions (read as free propositions; results that use them hold only modulo them):"
        );
        for a in spec.abstractions() {
            let _ = writeln!(
                h,
                "  {} ({}): {}",
                a.id(),
                comment(a.construct()),
                comment(a.reason())
            );
        }
    }
    if !spec.assumptions().is_empty() {
        let _ = writeln!(h, "\nAssumptions (the cases covered):");
        for a in spec.assumptions() {
            let _ = writeln!(h, "  {}: {}", comment(a.fact()), comment(a.text()));
        }
    }
    let _ = writeln!(h, "\nStatutes (namespace - id - title):");
    for p in plans {
        if let Some(s) = spec.statutes().get(p.index) {
            let _ = writeln!(
                h,
                "  {} - {} - {}",
                p.namespace,
                comment(s.id()),
                comment(s.meta().title())
            );
        }
    }
    h.push_str("-/\n\n");
    h
}
