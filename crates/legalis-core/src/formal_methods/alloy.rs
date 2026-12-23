//! Alloy output.
//!
//! An `Entity` signature carries one `Int` field per numeric fact, an
//! `attrs: Key -> lone Value` relation for text attributes and sets of
//! regions, relationships and opaque conditions (see [`super::ir`]). Alloy
//! has no strings, so attribute keys, compared texts and searched texts are
//! atoms (`K0`, `V0`, `P0`, with comments naming the text) and a fact fixes
//! which searched texts each compared text contains. Each statute becomes
//! the predicates `preconditions_<id>` and `applies_<id>`, with a `run`
//! command whose integer bit width fits every constant (Alloy's default
//! of 4 bits would wrap `age >= 18` around). Constants beyond 32-bit
//! integers and real arithmetic (`Calculation`, `Threshold`, `Fuzzy`,
//! `Temporal` with a non-zero rate) are opaque facts.
//!
//! No Alloy analyser runs in this crate's tests.

use super::ir::{
    BoolFact, Caps, Cmp, F, FormalExportError, IntFact, Lowering, Strictness, and, sanitize,
    statute_identifiers, walk,
};
use crate::Statute;
use std::collections::BTreeMap;
use std::fmt::Write as _;

type R<T> = Result<T, FormalExportError>;

const CAPS: Caps = Caps {
    reals: false,
    int_range: (-(1 << 31), (1 << 31) - 1),
};

fn comment(text: &str) -> String {
    crate::text::comment_text(text)
}

#[derive(Default)]
struct Atoms {
    keys: BTreeMap<String, usize>,
    values: BTreeMap<String, usize>,
    patterns: BTreeMap<String, usize>,
    regions: BTreeMap<(String, String), usize>,
    related: BTreeMap<(String, Option<String>), usize>,
    opaque: BTreeMap<String, usize>,
    percents: BTreeMap<String, usize>,
}

fn index<K: Ord + Clone>(map: &mut BTreeMap<K, usize>, k: &K) {
    if !map.contains_key(k) {
        let n = map.len();
        map.insert(k.clone(), n);
    }
}

impl Atoms {
    fn int_field(&self, fact: &IntFact) -> String {
        match fact {
            IntFact::Age => "entity_age".into(),
            IntFact::Income => "entity_income".into(),
            IntFact::Residency => "entity_residency_months".into(),
            IntFact::Duration(u) => format!("entity_duration_{}", format!("{u:?}").to_lowercase()),
            IntFact::Percent(c) => format!(
                "entity_percentage_{}",
                self.percents.get(c).copied().unwrap_or(usize::MAX)
            ),
            IntFact::Today => "entity_today".into(),
        }
    }

    fn get<K: Ord>(map: &BTreeMap<K, usize>, k: &K) -> usize {
        map.get(k).copied().unwrap_or(usize::MAX)
    }

    fn formula(&self, f: &F) -> R<String> {
        Ok(match f {
            F::True => "(no none)".into(),
            F::False => "(some none)".into(),
            F::Bool(b) => match b {
                BoolFact::Has(k) => format!("(some e.attrs[K{}])", Self::get(&self.keys, k)),
                BoolFact::Region(t, id) => format!(
                    "(R{} in e.regions)",
                    Self::get(&self.regions, &(t.clone(), id.clone()))
                ),
                BoolFact::Related(t, x) => format!(
                    "(L{} in e.relations)",
                    Self::get(&self.related, &(t.clone(), x.clone()))
                ),
                BoolFact::Decided(k) => format!("(O{} in e.decided)", Self::get(&self.opaque, k)),
                BoolFact::Holds(k) => format!("(O{} in e.holds)", Self::get(&self.opaque, k)),
                BoolFact::IsNum(k) => {
                    return Err(FormalExportError::Unsupported {
                        condition: format!("numeric attribute {k:?}"),
                        reason: "Alloy output has no real numbers".into(),
                    });
                }
            },
            F::Int { fact, cmp, value } => {
                let op = match cmp {
                    Cmp::Lt => "<",
                    Cmp::Le => "<=",
                    Cmp::Gt => ">",
                    Cmp::Ge => ">=",
                    Cmp::Eq => "=",
                    Cmp::Ne => "!=",
                };
                format!("(e.{} {op} {value})", self.int_field(fact))
            }
            F::StrEq { key, value } => format!(
                "(e.attrs[K{}] = V{})",
                Self::get(&self.keys, key),
                Self::get(&self.values, value)
            ),
            F::Contains { key, pattern } => format!(
                "(P{} in e.attrs[K{}].contains)",
                Self::get(&self.patterns, pattern),
                Self::get(&self.keys, key)
            ),
            F::Real { .. } => {
                return Err(FormalExportError::Unsupported {
                    condition: "real arithmetic".into(),
                    reason: "Alloy output has no real numbers".into(),
                });
            }
            F::And(v) => format!(
                "({})",
                v.iter()
                    .map(|x| self.formula(x))
                    .collect::<R<Vec<_>>>()?
                    .join(" and ")
            ),
            F::Or(v) => format!(
                "({})",
                v.iter()
                    .map(|x| self.formula(x))
                    .collect::<R<Vec<_>>>()?
                    .join(" or ")
            ),
            F::Not(x) => format!("(not {})", self.formula(x)?),
        })
    }
}

/// Bits a signed Alloy integer needs to hold every value in `values`
/// (at least Alloy's default of 4, at most 32).
fn bit_width(values: impl Iterator<Item = i128>) -> u32 {
    let mut bits = 4;
    for v in values {
        while bits < 32 {
            let max = (1i128 << (bits - 1)) - 1;
            let min = -(1i128 << (bits - 1));
            if v >= min && v <= max {
                break;
            }
            bits += 1;
        }
    }
    bits
}

/// A whole module.
pub(crate) fn module(name: &str, statutes: &[Statute], strictness: Strictness) -> R<String> {
    let idents = statute_identifiers(statutes, strictness == Strictness::Lenient)?;
    let mut lowering = Lowering::new(CAPS, strictness);
    let mut lowered = Vec::with_capacity(statutes.len());
    for statute in statutes {
        let mut pre = Vec::new();
        for c in &statute.preconditions {
            pre.push(lowering.lower(c)?.t);
        }
        let applies = lowering.applies(statute)?;
        lowered.push((and(pre), applies));
    }
    let sig = &lowering.sig;

    let mut atoms = Atoms::default();
    let mut ints = Vec::new();
    for (p, a) in &lowered {
        for f in [p, a] {
            walk(f, &mut |x| match x {
                F::StrEq { value, .. } => index(&mut atoms.values, value),
                F::Contains { pattern, .. } => index(&mut atoms.patterns, pattern),
                F::Int { value, .. } => ints.push(*value),
                _ => {}
            });
        }
    }
    for key in sig.keys.keys() {
        index(&mut atoms.keys, key);
    }
    for fact in &sig.ints {
        if let IntFact::Percent(c) = fact {
            index(&mut atoms.percents, c);
        }
    }
    for fact in &sig.bools {
        match fact {
            BoolFact::Region(t, id) => index(&mut atoms.regions, &(t.clone(), id.clone())),
            BoolFact::Related(t, x) => index(&mut atoms.related, &(t.clone(), x.clone())),
            BoolFact::Decided(k) => index(&mut atoms.opaque, k),
            _ => {}
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "module {}\n", sanitize(name));
    out.push_str(
        "// Generated by legalis-core (formal_methods::AlloyExporter). applies_<id> holds where\n// Condition::evaluate finds the statute in force, every precondition true and every\n// exception false. The current day is counted from 0001-01-01 (day 1).\n\n",
    );
    let sigs = |out: &mut String, parent: &str, prefix: &str, items: Vec<(usize, String)>| {
        if items.is_empty() {
            return;
        }
        let _ = writeln!(out, "abstract sig {parent} {{}}");
        for (i, text) in items {
            let _ = writeln!(
                out,
                "one sig {prefix}{i} extends {parent} {{}} // {}",
                comment(&text)
            );
        }
        out.push('\n');
    };
    sigs(
        &mut out,
        "Key",
        "K",
        atoms
            .keys
            .iter()
            .map(|(k, i)| (*i, format!("attribute {k:?}")))
            .collect(),
    );
    if !atoms.values.is_empty() || !atoms.keys.is_empty() {
        if atoms.patterns.is_empty() {
            out.push_str("// Attribute values; atoms other than the named ones are other texts.\nsig Value {}\n");
        } else {
            out.push_str("// Attribute values; atoms other than the named ones are other texts.\nsig Value { contains: set Pattern }\n");
        }
        for (v, i) in &atoms.values {
            let _ = writeln!(
                out,
                "one sig V{i} extends Value {{}} // {}",
                comment(&format!("{v:?}"))
            );
        }
        out.push('\n');
    }
    sigs(
        &mut out,
        "Pattern",
        "P",
        atoms
            .patterns
            .iter()
            .map(|(p, i)| (*i, format!("contains {p:?}")))
            .collect(),
    );
    sigs(
        &mut out,
        "Region",
        "R",
        atoms
            .regions
            .iter()
            .map(|((t, id), i)| (*i, format!("check_geographic({t}, {id:?})")))
            .collect(),
    );
    sigs(
        &mut out,
        "Relation",
        "L",
        atoms
            .related
            .iter()
            .map(|((t, x), i)| (*i, format!("check_relationship({t}, {x:?})")))
            .collect(),
    );
    sigs(
        &mut out,
        "Opaque",
        "O",
        atoms
            .opaque
            .iter()
            .map(|(k, i)| {
                (
                    *i,
                    format!(
                        "opaque: {}",
                        sig.opaque.get(k).map(String::as_str).unwrap_or(k)
                    ),
                )
            })
            .collect(),
    );

    let mut fields = Vec::new();
    let mut domains = Vec::new();
    for fact in &sig.ints {
        let field = atoms.int_field(fact);
        fields.push(format!("  {field}: one Int"));
        let (lo, _) = fact.range();
        if fact == &IntFact::Today {
            domains.push(format!("e.{field} >= 1"));
        } else if lo == 0 {
            domains.push(format!("e.{field} >= 0"));
        }
    }
    if !atoms.keys.is_empty() {
        fields.push("  attrs: Key -> lone Value".into());
    }
    if !atoms.regions.is_empty() {
        fields.push("  regions: set Region".into());
    }
    if !atoms.related.is_empty() {
        fields.push("  relations: set Relation".into());
    }
    if !atoms.opaque.is_empty() {
        fields.push("  decided: set Opaque".into());
        fields.push("  holds: set Opaque".into());
    }
    let _ = writeln!(out, "sig Entity {{\n{}\n}}\n", fields.join(",\n"));
    if !domains.is_empty() {
        let _ = writeln!(
            out,
            "fact Domains {{\n  all e: Entity | {}\n}}\n",
            domains.join(" and ")
        );
    }
    if !atoms.patterns.is_empty() {
        out.push_str("fact Containment {\n");
        for (v, vi) in &atoms.values {
            let inside: Vec<String> = atoms
                .patterns
                .iter()
                .filter(|(p, _)| v.contains(p.as_str()))
                .map(|(_, pi)| format!("P{pi}"))
                .collect();
            let set = if inside.is_empty() {
                "none".to_string()
            } else {
                inside.join(" + ")
            };
            let _ = writeln!(out, "  V{vi}.contains = {set}");
        }
        for (p, pi) in &atoms.patterns {
            for (q, qi) in &atoms.patterns {
                if p != q && p.contains(q.as_str()) {
                    let _ = writeln!(
                        out,
                        "  all v: Value | P{pi} in v.contains implies P{qi} in v.contains"
                    );
                }
            }
            if p.is_empty() {
                let _ = writeln!(out, "  all v: Value | P{pi} in v.contains");
            }
        }
        out.push_str("}\n\n");
    }
    let width = bit_width(ints.into_iter());
    for ((statute, ident), (pre, applies)) in statutes.iter().zip(&idents).zip(&lowered) {
        let _ = writeln!(
            out,
            "// Statute {}: {} (effect {:?}: {})",
            comment(&statute.id),
            comment(&statute.title),
            statute.effect.effect_type,
            comment(&statute.effect.description)
        );
        let _ = writeln!(
            out,
            "pred preconditions_{ident}[e: Entity] {{\n  {}\n}}",
            atoms.formula(pre)?
        );
        let _ = writeln!(
            out,
            "pred applies_{ident}[e: Entity] {{\n  {}\n}}",
            atoms.formula(applies)?
        );
        let _ = writeln!(out, "run applies_{ident} for 3 but {width} Int\n");
    }
    Ok(out)
}
