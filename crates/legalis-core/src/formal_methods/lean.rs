//! Lean 4 output.
//!
//! The entity and its facts are axiomatised (`axiom Entity : Type`,
//! `axiom Entity.age : Entity → Nat`, ...); every condition becomes a
//! proposition about `e : Entity` (see [`super::ir`] for the meaning), and
//! every statute three definitions and an axiom:
//!
//! ```text
//! noncomputable def <id>_preconditions (e : Entity) : Prop := ...
//! noncomputable def <id>_applies (e : Entity) : Prop := ...   -- in force, preconditions, no exception
//! noncomputable def <id>_effect (e : Entity) : Prop := grants e "..."
//! axiom <id>_rule : ∀ e : Entity, <id>_applies e → <id>_effect e
//! ```
//!
//! Comparisons are written with `Nat.le` / `Nat.lt` and equality; text
//! containment is defined (`textContains s p := ∃ a b, s = a ++ p ++ b`,
//! written with `String.append`). Lean has no real numbers without Mathlib,
//! so `Calculation`, `Threshold`, `Fuzzy` and `Temporal` with a non-zero
//! rate are opaque facts (`Entity.decided` / `Entity.holds` applied to the
//! condition's full text).

use super::ir::{
    BoolFact, Caps, Cmp, F, FormalExportError, IntFact, Lowering, Signature, Strictness, and,
    statute_identifiers, walk,
};
use crate::{Condition, EffectType, Statute};
use std::collections::BTreeSet;
use std::fmt::Write as _;

type R<T> = Result<T, FormalExportError>;

pub(crate) const CAPS: Caps = Caps {
    reals: false,
    // Natural-number literals; OxiLean reads 64-bit literals.
    int_range: (0, u64::MAX as i128),
};

/// A Lean 4 string literal.
pub(crate) fn string_lit(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn int_term(fact: &IntFact, q: &str) -> String {
    match fact {
        IntFact::Age => format!("({q}Entity.age e)"),
        IntFact::Income => format!("({q}Entity.income e)"),
        IntFact::Residency => format!("({q}Entity.residencyMonths e)"),
        IntFact::Duration(u) => format!("({q}Entity.duration e {})", string_lit(&format!("{u:?}"))),
        IntFact::Percent(c) => format!("({q}Entity.percentage e {})", string_lit(c)),
        IntFact::Today => format!("({q}Entity.today e)"),
    }
}

/// The proposition for `f` about `e`.
pub(crate) fn formula(f: &F, q: &str) -> R<String> {
    Ok(match f {
        F::True => "True".into(),
        F::False => "False".into(),
        F::Bool(b) => match b {
            BoolFact::Has(k) => format!("({q}Entity.hasAttr e {})", string_lit(k)),
            BoolFact::Region(t, id) => {
                format!(
                    "({q}Entity.inRegion e {} {})",
                    string_lit(t),
                    string_lit(id)
                )
            }
            BoolFact::Related(t, Some(x)) => {
                format!(
                    "({q}Entity.relatedTo e {} {})",
                    string_lit(t),
                    string_lit(x)
                )
            }
            BoolFact::Related(t, None) => {
                format!("({q}Entity.hasRelationship e {})", string_lit(t))
            }
            BoolFact::Decided(k) => format!("({q}Entity.decided e {})", string_lit(k)),
            BoolFact::Holds(k) => format!("({q}Entity.holds e {})", string_lit(k)),
            BoolFact::IsNum(k) => {
                return Err(FormalExportError::Unsupported {
                    condition: format!("numeric attribute {k:?}"),
                    reason: "Lean output has no real numbers".into(),
                });
            }
        },
        F::Int { fact, cmp, value } => {
            let x = int_term(fact, q);
            match cmp {
                Cmp::Lt => format!("(Nat.lt {x} {value})"),
                Cmp::Le => format!("(Nat.le {x} {value})"),
                Cmp::Gt => format!("(Nat.lt {value} {x})"),
                Cmp::Ge => format!("(Nat.le {value} {x})"),
                Cmp::Eq => format!("({x} = {value})"),
                Cmp::Ne => format!("(¬ ({x} = {value}))"),
            }
        }
        F::StrEq { key, value } => {
            format!(
                "({q}Entity.attr e {} = {})",
                string_lit(key),
                string_lit(value)
            )
        }
        F::Contains { key, pattern } => format!(
            "({q}textContains ({q}Entity.attr e {}) {})",
            string_lit(key),
            string_lit(pattern)
        ),
        F::Real { .. } => {
            return Err(FormalExportError::Unsupported {
                condition: "real arithmetic".into(),
                reason: "Lean output has no real numbers".into(),
            });
        }
        F::And(v) => format!(
            "({})",
            v.iter()
                .map(|x| formula(x, q))
                .collect::<R<Vec<_>>>()?
                .join(" ∧ ")
        ),
        F::Or(v) => format!(
            "({})",
            v.iter()
                .map(|x| formula(x, q))
                .collect::<R<Vec<_>>>()?
                .join(" ∨ ")
        ),
        F::Not(x) => format!("(¬ {})", formula(x, q)?),
    })
}

/// Text safe inside a Lean comment: comments nest, so `/-` and `-/` are
/// defused.
pub(crate) fn comment_text(text: &str) -> String {
    text.replace("/-", "/ -").replace("-/", "- /")
}

pub(crate) fn effect_name(t: &EffectType) -> &'static str {
    match t {
        EffectType::Grant => "grants",
        EffectType::Revoke => "revokes",
        EffectType::Obligation => "obligates",
        EffectType::Prohibition => "prohibits",
        EffectType::MonetaryTransfer => "transfers",
        EffectType::StatusChange => "changesStatus",
        EffectType::Custom => "customEffect",
    }
}

fn uses_contains(formulas: &[&F]) -> bool {
    let mut found = false;
    for f in formulas {
        walk(f, &mut |x| found |= matches!(x, F::Contains { .. }));
    }
    found
}

/// The declarations; `q` qualifies references to them (OxiLean does not
/// resolve names through the enclosing namespace yet, so references are
/// written in full, which Lean accepts too).
fn preamble(sig: &Signature, contains: bool, effects: &BTreeSet<&'static str>, q: &str) -> String {
    let mut lines: Vec<&str> =
        vec!["/-- An entity whose facts the statutes read. -/\naxiom Entity : Type"];
    for fact in &sig.ints {
        lines.push(match fact {
            IntFact::Age => "axiom Entity.age : §Entity → Nat",
            IntFact::Income => "axiom Entity.income : §Entity → Nat",
            IntFact::Residency => "axiom Entity.residencyMonths : §Entity → Nat",
            IntFact::Duration(_) => "axiom Entity.duration : §Entity → String → Nat",
            IntFact::Percent(_) => "axiom Entity.percentage : §Entity → String → Nat",
            IntFact::Today => {
                "/-- The current day, counted from 0001-01-01 (day 1). -/\naxiom Entity.today : §Entity → Nat"
            }
        });
    }
    for fact in &sig.bools {
        lines.push(match fact {
            BoolFact::Has(_) => "axiom Entity.hasAttr : §Entity → String → Prop",
            BoolFact::Region(..) => "axiom Entity.inRegion : §Entity → String → String → Prop",
            BoolFact::Related(_, Some(_)) => {
                "axiom Entity.relatedTo : §Entity → String → String → Prop"
            }
            BoolFact::Related(_, None) => "axiom Entity.hasRelationship : §Entity → String → Prop",
            BoolFact::Decided(_) => {
                "/-- Opaque: `Condition::evaluate` decides the condition with this text. -/\naxiom Entity.decided : §Entity → String → Prop"
            }
            BoolFact::Holds(_) => {
                "/-- Opaque: the condition with this text holds. -/\naxiom Entity.holds : §Entity → String → Prop"
            }
            BoolFact::IsNum(_) => continue,
        });
    }
    if sig
        .keys
        .values()
        .any(|k| !k.constants.is_empty() || !k.patterns.is_empty())
    {
        lines.push(
            "/-- The attribute's value (meaningful where `Entity.hasAttr` holds). -/\naxiom Entity.attr : §Entity → String → String",
        );
    }
    if contains {
        lines.push(
            "/-- `s` contains `p` as a contiguous part. -/\ndef textContains (s p : String) : Prop :=\n  ∃ a b : String, s = String.append (String.append a p) b",
        );
    }
    let mut seen = BTreeSet::new();
    let mut out = String::new();
    for line in lines {
        if seen.insert(line) {
            out.push_str(&line.replace('§', q));
            out.push('\n');
        }
    }
    for e in effects {
        let _ = writeln!(out, "axiom {e} : {q}Entity → String → Prop");
    }
    out
}

/// The definitions of one statute (see the module documentation).
fn statute_defs(statute: &Statute, ident: &str, pre: &F, applies: &F, q: &str) -> R<String> {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "/-- Statute {}: {} -/",
        comment_text(&statute.id),
        comment_text(&statute.title)
    );
    let _ = writeln!(
        out,
        "noncomputable def {ident}_preconditions (e : {q}Entity) : Prop :=\n  {}",
        formula(pre, q)?
    );
    let _ = writeln!(
        out,
        "noncomputable def {ident}_applies (e : {q}Entity) : Prop :=\n  {}",
        formula(applies, q)?
    );
    let _ = writeln!(
        out,
        "noncomputable def {ident}_effect (e : {q}Entity) : Prop :=\n  {q}{} e {}",
        effect_name(&statute.effect.effect_type),
        string_lit(&statute.effect.description)
    );
    let _ = writeln!(
        out,
        "/-- Legal rule: where the statute applies, its effect follows. -/\naxiom {ident}_rule : ∀ e : {q}Entity, {q}{ident}_applies e → {q}{ident}_effect e"
    );
    Ok(out)
}

fn lower_statutes(statutes: &[Statute], strictness: Strictness) -> R<(Lowering, Vec<(F, F)>)> {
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
    Ok((lowering, lowered))
}

/// A whole module.
pub(crate) fn module(namespace: &str, statutes: &[Statute], strictness: Strictness) -> R<String> {
    let idents = statute_identifiers(statutes, strictness == Strictness::Lenient)?;
    let (lowering, lowered) = lower_statutes(statutes, strictness)?;
    let all: Vec<&F> = lowered.iter().flat_map(|(p, a)| [p, a]).collect();
    let effects: BTreeSet<&'static str> = statutes
        .iter()
        .map(|s| effect_name(&s.effect.effect_type))
        .collect();
    let ns = super::ir::sanitize(namespace);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "/-! Generated by legalis-core (formal_methods::Lean4Exporter). Conditions mean what\n    `Condition::evaluate` decides: `_applies` holds where the engine finds the statute\n    in force, every precondition true and every exception false. -/"
    );
    let _ = writeln!(out, "namespace {ns}\n");
    let q = format!("{ns}.");
    out.push_str(&preamble(&lowering.sig, uses_contains(&all), &effects, &q));
    out.push('\n');
    for ((statute, ident), (pre, applies)) in statutes.iter().zip(&idents).zip(&lowered) {
        out.push_str(&statute_defs(statute, ident, pre, applies, &q)?);
        out.push('\n');
    }
    let _ = writeln!(out, "end {ns}");
    Ok(out)
}

/// One statute's definitions (without the preamble that declares
/// `Entity` and its facts).
pub(crate) fn statute(statute: &Statute, strictness: Strictness) -> R<String> {
    let ident = super::ir::sanitize(&statute.id);
    let (_, lowered) = lower_statutes(std::slice::from_ref(statute), strictness)?;
    let (pre, applies) = lowered.first().cloned().unwrap_or((F::True, F::True));
    statute_defs(statute, &ident, &pre, &applies, "")
}

/// `T(condition)` as a proposition about `e`.
pub(crate) fn condition(condition: &Condition, strictness: Strictness) -> R<String> {
    let mut lowering = Lowering::new(CAPS, strictness);
    formula(&lowering.lower(condition)?.t, "")
}
