//! SMT-LIB 2.6 output (logic `QF_LIRA`: Booleans, integers, reals).
//!
//! Every fact of [`super::ir`] is a declared constant. Text attributes are
//! encoded without the theory of strings, which solvers support unevenly:
//! for an attribute `k` compared with the texts `c1..cn` and searched for
//! the texts `p1..pm`, the Booleans `eq_k_i` ("the value is `ci`") and
//! `ct_k_j` ("the value contains `pj`") are declared with the axioms
//!
//! - at most one `eq_k_i` holds, and each implies `has_k`; each `ct_k_j`
//!   implies `has_k`, and `ct` of the empty text is `has_k`;
//! - `eq_k_i` fixes every `ct_k_j` (whether `ci` contains `pj`, computed
//!   here);
//! - `ct` of a text implies `ct` of every text it contains.
//!
//! This is exact: when no `eq` holds, the values `p1 # p2 # ...` (the
//! required texts joined by a character that occurs in no constant or
//! pattern) realise any assignment of the `ct` that the axioms allow.
//! A numeric reading of the attribute (`isnum_k`, `num_k`) is tied to the
//! constants it can equal (`eq_k_i` implies the value `ci` parses to); an
//! attribute that is both read as a number and searched for text cannot be
//! encoded exactly and is refused by the strict export.

use super::ir::{
    BoolFact, Caps, Cmp, F, FormalExportError, IntFact, Linear, Lowering, RealFact, Signature,
    Strictness,
};
use crate::money::Decimal;
use crate::{Condition, Statute};
use std::collections::BTreeMap;
use std::fmt::Write as _;

type R<T> = Result<T, FormalExportError>;

/// Generated SMT-LIB names for the facts of a signature.
pub(crate) struct Names {
    keys: BTreeMap<String, usize>,
    constants: BTreeMap<(String, String), usize>,
    patterns: BTreeMap<(String, String), usize>,
    percents: BTreeMap<String, usize>,
    regions: BTreeMap<(String, String), usize>,
    related: BTreeMap<(String, Option<String>), usize>,
    formulas: BTreeMap<String, usize>,
    sums: BTreeMap<Vec<(Decimal, String)>, usize>,
    opaque: BTreeMap<String, usize>,
}

impl Names {
    pub(crate) fn new(sig: &Signature) -> Self {
        let mut names = Self {
            keys: BTreeMap::new(),
            constants: BTreeMap::new(),
            patterns: BTreeMap::new(),
            percents: BTreeMap::new(),
            regions: BTreeMap::new(),
            related: BTreeMap::new(),
            formulas: BTreeMap::new(),
            sums: BTreeMap::new(),
            opaque: BTreeMap::new(),
        };
        for (i, (key, use_)) in sig.keys.iter().enumerate() {
            names.keys.insert(key.clone(), i);
            for (j, c) in use_.constants.iter().enumerate() {
                names.constants.insert((key.clone(), c.clone()), j);
            }
            for (j, p) in use_.patterns.iter().enumerate() {
                names.patterns.insert((key.clone(), p.clone()), j);
            }
        }
        for fact in &sig.ints {
            if let IntFact::Percent(c) = fact {
                let n = names.percents.len();
                names.percents.insert(c.clone(), n);
            }
        }
        for fact in &sig.bools {
            match fact {
                BoolFact::Region(t, id) => {
                    let n = names.regions.len();
                    names.regions.insert((t.clone(), id.clone()), n);
                }
                BoolFact::Related(t, target) => {
                    let n = names.related.len();
                    names.related.insert((t.clone(), target.clone()), n);
                }
                _ => {}
            }
        }
        for fact in &sig.reals {
            match fact {
                RealFact::Formula(f) => {
                    let n = names.formulas.len();
                    names.formulas.insert(f.clone(), n);
                }
                RealFact::Sum(w) => {
                    let n = names.sums.len();
                    names.sums.insert(w.clone(), n);
                }
                RealFact::Num(_) => {}
            }
        }
        for (i, key) in sig.opaque.keys().enumerate() {
            names.opaque.insert(key.clone(), i);
        }
        names
    }

    fn key(&self, key: &str) -> usize {
        self.keys.get(key).copied().unwrap_or(usize::MAX)
    }

    pub(crate) fn int(&self, fact: &IntFact) -> String {
        match fact {
            IntFact::Age => "age".into(),
            IntFact::Income => "income".into(),
            IntFact::Residency => "residency_months".into(),
            IntFact::Duration(u) => format!("duration_{}", format!("{u:?}").to_lowercase()),
            IntFact::Percent(c) => format!(
                "percent_{}",
                self.percents.get(c).copied().unwrap_or(usize::MAX)
            ),
            IntFact::Today => "today".into(),
        }
    }

    pub(crate) fn boolean(&self, fact: &BoolFact) -> String {
        match fact {
            BoolFact::Has(k) => format!("has_{}", self.key(k)),
            BoolFact::IsNum(k) => format!("isnum_{}", self.key(k)),
            BoolFact::Region(t, id) => format!(
                "region_{}",
                self.regions
                    .get(&(t.clone(), id.clone()))
                    .copied()
                    .unwrap_or(usize::MAX)
            ),
            BoolFact::Related(t, target) => format!(
                "related_{}",
                self.related
                    .get(&(t.clone(), target.clone()))
                    .copied()
                    .unwrap_or(usize::MAX)
            ),
            BoolFact::Decided(k) => format!(
                "decided_{}",
                self.opaque.get(k).copied().unwrap_or(usize::MAX)
            ),
            BoolFact::Holds(k) => format!(
                "holds_{}",
                self.opaque.get(k).copied().unwrap_or(usize::MAX)
            ),
        }
    }

    pub(crate) fn eq(&self, key: &str, value: &str) -> String {
        format!(
            "eq_{}_{}",
            self.key(key),
            self.constants
                .get(&(key.to_string(), value.to_string()))
                .copied()
                .unwrap_or(usize::MAX)
        )
    }

    pub(crate) fn ct(&self, key: &str, pattern: &str) -> String {
        format!(
            "ct_{}_{}",
            self.key(key),
            self.patterns
                .get(&(key.to_string(), pattern.to_string()))
                .copied()
                .unwrap_or(usize::MAX)
        )
    }

    pub(crate) fn real(&self, fact: &RealFact) -> String {
        match fact {
            RealFact::Num(k) => format!("num_{}", self.key(k)),
            RealFact::Formula(f) => format!(
                "formula_{}",
                self.formulas.get(f).copied().unwrap_or(usize::MAX)
            ),
            RealFact::Sum(w) => {
                format!("sum_{}", self.sums.get(w).copied().unwrap_or(usize::MAX))
            }
        }
    }
}

/// A comment line: newlines escaped so the text cannot end the comment.
fn comment(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn int_lit(v: i128) -> String {
    if v < 0 {
        format!("(- {})", v.unsigned_abs())
    } else {
        v.to_string()
    }
}

/// A real literal: decimal notation with a point, negatives as `(- x)`.
pub(crate) fn real_lit(d: Decimal) -> String {
    let text = d.abs().normalized().to_string();
    let text = if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    };
    if d.is_negative() {
        format!("(- {text})")
    } else {
        text
    }
}

fn linear(names: &Names, l: &Linear) -> String {
    let mut parts: Vec<String> = l
        .terms
        .iter()
        .map(|(c, f)| {
            if *c == Decimal::ONE {
                names.real(f)
            } else {
                format!("(* {} {})", real_lit(*c), names.real(f))
            }
        })
        .collect();
    if !l.constant.is_zero() || parts.is_empty() {
        parts.push(real_lit(l.constant));
    }
    if parts.len() == 1 {
        parts.pop().unwrap_or_default()
    } else {
        format!("(+ {})", parts.join(" "))
    }
}

fn op(cmp: Cmp) -> &'static str {
    match cmp {
        Cmp::Lt => "<",
        Cmp::Le => "<=",
        Cmp::Eq | Cmp::Ne => "=",
        Cmp::Ge => ">=",
        Cmp::Gt => ">",
    }
}

/// The formula in SMT-LIB syntax.
pub(crate) fn formula(names: &Names, f: &F) -> String {
    match f {
        F::True => "true".into(),
        F::False => "false".into(),
        F::Bool(b) => names.boolean(b),
        F::Int { fact, cmp, value } => {
            let atom = format!("({} {} {})", op(*cmp), names.int(fact), int_lit(*value));
            if *cmp == Cmp::Ne {
                format!("(not {atom})")
            } else {
                atom
            }
        }
        F::StrEq { key, value } => names.eq(key, value),
        F::Contains { key, pattern } => names.ct(key, pattern),
        F::Real { lhs, cmp } => {
            // `terms cmp -constant`: solvers turn a single term compared
            // with a constant into a bound.
            let terms = Linear {
                terms: lhs.terms.clone(),
                constant: Decimal::ZERO,
            };
            let rhs = lhs.constant.checked_neg().unwrap_or(Decimal::ZERO);
            let atom = format!("({} {} {})", op(*cmp), linear(names, &terms), real_lit(rhs));
            if *cmp == Cmp::Ne {
                format!("(not {atom})")
            } else {
                atom
            }
        }
        F::And(v) => format!(
            "(and {})",
            v.iter()
                .map(|x| formula(names, x))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        F::Or(v) => format!(
            "(or {})",
            v.iter()
                .map(|x| formula(names, x))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        F::Not(x) => format!("(not {})", formula(names, x)),
    }
}

/// The value `text` parses to as `str::parse::<f64>` does, if finite.
pub(crate) fn finite_number(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Declarations and axioms for every fact of `sig`.
pub(crate) fn declarations(sig: &Signature, names: &Names, strict: bool) -> R<String> {
    let mut out = String::new();
    for fact in &sig.ints {
        let name = names.int(fact);
        let (lo, hi) = fact.range();
        let _ = writeln!(out, "; {name}: {}", comment(&fact.describe()));
        let _ = writeln!(out, "(declare-const {name} Int)");
        let _ = writeln!(
            out,
            "(assert (and (<= {} {name}) (<= {name} {})))",
            int_lit(lo),
            int_lit(hi)
        );
    }
    for fact in &sig.bools {
        let name = names.boolean(fact);
        let what = match fact {
            BoolFact::Has(k) => format!("attribute {k:?} is present"),
            BoolFact::IsNum(k) => format!("attribute {k:?} parses as a finite number"),
            BoolFact::Region(t, id) => format!("check_geographic({t}, {id:?})"),
            BoolFact::Related(t, Some(x)) => format!("check_relationship({t}, Some({x:?}))"),
            BoolFact::Related(t, None) => format!("check_relationship({t}, None)"),
            BoolFact::Decided(k) => format!(
                "opaque, not decided here: Condition::evaluate decides {}",
                sig.opaque.get(k).map(String::as_str).unwrap_or(k)
            ),
            BoolFact::Holds(k) => format!(
                "opaque, not decided here: {} holds",
                sig.opaque.get(k).map(String::as_str).unwrap_or(k)
            ),
        };
        let _ = writeln!(out, "; {name}: {}", comment(&what));
        let _ = writeln!(out, "(declare-const {name} Bool)");
    }
    for (key, use_) in &sig.keys {
        let has = names.boolean(&BoolFact::Has(key.clone()));
        let eqs: Vec<(String, &String)> = use_
            .constants
            .iter()
            .map(|c| (names.eq(key, c), c))
            .collect();
        let cts: Vec<(String, &String)> = use_
            .patterns
            .iter()
            .map(|p| (names.ct(key, p), p))
            .collect();
        for (name, c) in &eqs {
            let _ = writeln!(
                out,
                "; {name}: attribute {} equals {}",
                comment(&format!("{key:?}")),
                comment(&format!("{c:?}"))
            );
            let _ = writeln!(out, "(declare-const {name} Bool)");
            let _ = writeln!(out, "(assert (=> {name} {has}))");
        }
        for (i, (a, _)) in eqs.iter().enumerate() {
            for (b, _) in eqs.iter().skip(i + 1) {
                let _ = writeln!(out, "(assert (not (and {a} {b})))");
            }
        }
        for (name, p) in &cts {
            let _ = writeln!(
                out,
                "; {name}: attribute {} contains {}",
                comment(&format!("{key:?}")),
                comment(&format!("{p:?}"))
            );
            let _ = writeln!(out, "(declare-const {name} Bool)");
            if p.is_empty() {
                let _ = writeln!(out, "(assert (= {name} {has}))");
            } else {
                let _ = writeln!(out, "(assert (=> {name} {has}))");
            }
        }
        for (e, c) in &eqs {
            for (t, p) in &cts {
                if c.contains(p.as_str()) {
                    let _ = writeln!(out, "(assert (=> {e} {t}))");
                } else {
                    let _ = writeln!(out, "(assert (=> {e} (not {t})))");
                }
            }
        }
        for (t, p) in &cts {
            for (u, q) in &cts {
                if p != q && p.contains(q.as_str()) {
                    let _ = writeln!(out, "(assert (=> {t} {u}))");
                }
            }
        }
        if use_.numeric {
            if strict && !use_.patterns.is_empty() {
                return Err(FormalExportError::Unsupported {
                    condition: format!("attribute {key:?}"),
                    reason: "it is both read as a number and searched for text".into(),
                });
            }
            let is_num = names.boolean(&BoolFact::IsNum(key.clone()));
            let num = names.real(&RealFact::Num(key.clone()));
            let _ = writeln!(
                out,
                "; {num}: the numeric value of attribute {}",
                comment(&format!("{key:?}"))
            );
            let _ = writeln!(out, "(declare-const {num} Real)");
            let _ = writeln!(out, "(assert (=> {is_num} {has}))");
            for (e, c) in &eqs {
                match finite_number(c).map(Decimal::from_f64_shortest) {
                    Some(Ok(v)) => {
                        let _ = writeln!(
                            out,
                            "(assert (=> {e} (and {is_num} (= {num} {}))))",
                            real_lit(v)
                        );
                    }
                    Some(Err(_)) => {
                        if strict {
                            return Err(FormalExportError::Unsupported {
                                condition: format!("attribute {key:?} = {c:?}"),
                                reason: "the number is too large for exact arithmetic".into(),
                            });
                        }
                        let _ = writeln!(out, "; (value of {e} not tied to {num}: too large)");
                    }
                    None => {
                        let _ = writeln!(out, "(assert (=> {e} (not {is_num})))");
                    }
                }
            }
        }
    }
    for fact in &sig.reals {
        let name = names.real(fact);
        match fact {
            RealFact::Formula(f) => {
                let _ = writeln!(
                    out,
                    "; {name}: evaluate_formula({})",
                    comment(&format!("{f:?}"))
                );
                let _ = writeln!(out, "(declare-const {name} Real)");
            }
            RealFact::Sum(weights) => {
                let lin = Linear {
                    terms: weights
                        .iter()
                        .map(|(c, k)| (*c, RealFact::Num(k.clone())))
                        .collect(),
                    constant: Decimal::ZERO,
                };
                let _ = writeln!(out, "; {name}: a Threshold total");
                let _ = writeln!(out, "(declare-const {name} Real)");
                let _ = writeln!(out, "(assert (= {name} {}))", linear(names, &lin));
            }
            RealFact::Num(_) => {}
        }
    }
    Ok(out)
}

/// Integers SMT-LIB can write: any.
pub(crate) const CAPS: Caps = Caps {
    reals: true,
    int_range: (i128::MIN, i128::MAX),
};

/// `T(condition)` as a term over the generated names (declared by
/// [`condition_script`]).
pub(crate) fn condition_term(condition: &Condition, strictness: Strictness) -> R<String> {
    let mut lowering = Lowering::new(CAPS, strictness);
    let tf = lowering.lower(condition)?;
    let names = Names::new(&lowering.sig);
    Ok(formula(&names, &tf.t))
}

fn script(
    title: &str,
    lowering: &Lowering,
    definitions: &[(String, F)],
    strict: bool,
) -> R<String> {
    let names = Names::new(&lowering.sig);
    let mut out = String::new();
    let _ = writeln!(out, "; {}", comment(title));
    out.push_str(
        "; Generated by legalis-core (formal_methods::SMTLIBExporter). A model is an evaluation\n; context in which Condition::evaluate gives the result asserted below.\n",
    );
    out.push_str("(set-logic QF_LIRA)\n");
    out.push_str(&declarations(&lowering.sig, &names, strict)?);
    for (name, f) in definitions {
        let _ = writeln!(out, "(define-fun {name} () Bool {})", formula(&names, f));
    }
    Ok(out)
}

/// A script asserting that `condition` evaluates to `Ok(true)`.
pub(crate) fn condition_script(condition: &Condition, strictness: Strictness) -> R<String> {
    let mut lowering = Lowering::new(CAPS, strictness);
    let tf = lowering.lower(condition)?;
    let mut out = script(
        &format!("Condition: {condition}"),
        &lowering,
        &[
            ("condition_true".into(), tf.t),
            ("condition_false".into(), tf.f),
        ],
        strictness != Strictness::Lenient,
    )?;
    out.push_str("(assert condition_true)\n(check-sat)\n");
    Ok(out)
}

/// A script asserting that `statute` applies (see [`super::ir`]).
pub(crate) fn statute_script(statute: &Statute, strictness: Strictness) -> R<String> {
    let mut lowering = Lowering::new(CAPS, strictness);
    let applies = lowering.applies(statute)?;
    let ident = super::ir::sanitize(&statute.id);
    let name = format!("{ident}_applies");
    let mut out = script(
        &format!("Statute {}: {}", statute.id, statute.title),
        &lowering,
        &[(name.clone(), applies)],
        strictness != Strictness::Lenient,
    )?;
    let _ = writeln!(out, "(assert {name})\n(check-sat)");
    Ok(out)
}
