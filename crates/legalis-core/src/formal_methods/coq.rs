//! Coq output.
//!
//! The same model as the Lean output ([`super::lean`]): `Parameter Entity :
//! Type`, one `Parameter` per fact used, binary naturals (`N`, so large
//! amounts do not become unary numbers), `string` for text, and per statute
//! `Definition <id>_preconditions`, `<id>_applies`, `<id>_effect` and
//! `Axiom <id>_rule`. Text containment is defined
//! (`exists a b, s = a ++ p ++ b`). Coq string literals are ASCII with `""`
//! for a quote; the strict export refuses other text.
//!
//! No Coq checker runs in this crate's tests; the output is compared with
//! hand-written expected text.

use super::ir::{
    BoolFact, Caps, Cmp, F, FormalExportError, IntFact, Lowering, Signature, Strictness, and,
    sanitize, statute_identifiers, walk,
};
use crate::{Condition, EffectType, Statute};
use std::collections::BTreeSet;
use std::fmt::Write as _;

type R<T> = Result<T, FormalExportError>;

pub(crate) const CAPS: Caps = Caps {
    reals: false,
    int_range: (0, i128::MAX),
};

/// A Coq string literal (`"` doubled).
///
/// # Errors
///
/// [`FormalExportError::Unrepresentable`] for non-ASCII or control
/// characters when `strict`.
fn string_lit(text: &str, strict: bool) -> R<String> {
    if strict && text.chars().any(|c| !c.is_ascii() || c.is_ascii_control()) {
        return Err(FormalExportError::Unrepresentable(text.to_string()));
    }
    Ok(format!("\"{}\"", text.replace('"', "\"\"")))
}

struct Printer {
    strict: bool,
}

impl Printer {
    fn s(&self, text: &str) -> R<String> {
        string_lit(text, self.strict)
    }

    fn int_term(&self, fact: &IntFact) -> R<String> {
        Ok(match fact {
            IntFact::Age => "(entity_age e)".into(),
            IntFact::Income => "(entity_income e)".into(),
            IntFact::Residency => "(entity_residency_months e)".into(),
            IntFact::Duration(u) => format!("(entity_duration e {})", self.s(&format!("{u:?}"))?),
            IntFact::Percent(c) => format!("(entity_percentage e {})", self.s(c)?),
            IntFact::Today => "(entity_today e)".into(),
        })
    }

    fn formula(&self, f: &F) -> R<String> {
        Ok(match f {
            F::True => "True".into(),
            F::False => "False".into(),
            F::Bool(b) => match b {
                BoolFact::Has(k) => format!("(entity_has_attr e {})", self.s(k)?),
                BoolFact::Region(t, id) => {
                    format!("(entity_in_region e {} {})", self.s(t)?, self.s(id)?)
                }
                BoolFact::Related(t, Some(x)) => {
                    format!("(entity_related_to e {} {})", self.s(t)?, self.s(x)?)
                }
                BoolFact::Related(t, None) => {
                    format!("(entity_has_relationship e {})", self.s(t)?)
                }
                BoolFact::Decided(k) => format!("(entity_decided e {})", self.s(k)?),
                BoolFact::Holds(k) => format!("(entity_holds e {})", self.s(k)?),
                BoolFact::IsNum(k) => {
                    return Err(FormalExportError::Unsupported {
                        condition: format!("numeric attribute {k:?}"),
                        reason: "Coq output has no real numbers".into(),
                    });
                }
            },
            F::Int { fact, cmp, value } => {
                let x = self.int_term(fact)?;
                let op = match cmp {
                    Cmp::Lt => "<",
                    Cmp::Le => "<=",
                    Cmp::Gt => ">",
                    Cmp::Ge => ">=",
                    Cmp::Eq => "=",
                    Cmp::Ne => "<>",
                };
                format!("({x} {op} {value})%N")
            }
            F::StrEq { key, value } => {
                format!("(entity_attr e {} = {})", self.s(key)?, self.s(value)?)
            }
            F::Contains { key, pattern } => format!(
                "(text_contains (entity_attr e {}) {})",
                self.s(key)?,
                self.s(pattern)?
            ),
            F::Real { .. } => {
                return Err(FormalExportError::Unsupported {
                    condition: "real arithmetic".into(),
                    reason: "Coq output has no real numbers".into(),
                });
            }
            F::And(v) => format!(
                "({})",
                v.iter()
                    .map(|x| self.formula(x))
                    .collect::<R<Vec<_>>>()?
                    .join(" /\\ ")
            ),
            F::Or(v) => format!(
                "({})",
                v.iter()
                    .map(|x| self.formula(x))
                    .collect::<R<Vec<_>>>()?
                    .join(" \\/ ")
            ),
            F::Not(x) => format!("(~ {})", self.formula(x)?),
        })
    }
}

/// Text safe inside a Coq comment: comments nest and string literals are
/// lexed inside them, so `(*`, `*)` and `"` are defused.
pub(crate) fn comment_text(text: &str) -> String {
    text.replace("(*", "( *")
        .replace("*)", "* )")
        .replace('"', "'")
}

fn effect_name(t: &EffectType) -> &'static str {
    match t {
        EffectType::Grant => "grants",
        EffectType::Revoke => "revokes",
        EffectType::Obligation => "obligates",
        EffectType::Prohibition => "prohibits",
        EffectType::MonetaryTransfer => "transfers",
        EffectType::StatusChange => "changes_status",
        EffectType::Custom => "custom_effect",
    }
}

fn preamble(sig: &Signature, contains: bool, effects: &BTreeSet<&'static str>) -> String {
    let mut lines: Vec<&str> = vec!["Parameter Entity : Type."];
    for fact in &sig.ints {
        lines.push(match fact {
            IntFact::Age => "Parameter entity_age : Entity -> N.",
            IntFact::Income => "Parameter entity_income : Entity -> N.",
            IntFact::Residency => "Parameter entity_residency_months : Entity -> N.",
            IntFact::Duration(_) => "Parameter entity_duration : Entity -> string -> N.",
            IntFact::Percent(_) => "Parameter entity_percentage : Entity -> string -> N.",
            IntFact::Today => {
                "(* The current day, counted from 0001-01-01 (day 1). *)\nParameter entity_today : Entity -> N."
            }
        });
    }
    let mut attr = false;
    for fact in &sig.bools {
        lines.push(match fact {
            BoolFact::Has(_) => "Parameter entity_has_attr : Entity -> string -> Prop.",
            BoolFact::Region(..) => "Parameter entity_in_region : Entity -> string -> string -> Prop.",
            BoolFact::Related(_, Some(_)) => {
                "Parameter entity_related_to : Entity -> string -> string -> Prop."
            }
            BoolFact::Related(_, None) => {
                "Parameter entity_has_relationship : Entity -> string -> Prop."
            }
            BoolFact::Decided(_) => {
                "(* Opaque: Condition::evaluate decides the condition with this text. *)\nParameter entity_decided : Entity -> string -> Prop."
            }
            BoolFact::Holds(_) => {
                "(* Opaque: the condition with this text holds. *)\nParameter entity_holds : Entity -> string -> Prop."
            }
            BoolFact::IsNum(_) => continue,
        });
    }
    if sig
        .keys
        .values()
        .any(|k| !k.constants.is_empty() || !k.patterns.is_empty())
    {
        attr = true;
    }
    let mut seen = BTreeSet::new();
    let mut out = String::new();
    for line in lines {
        if seen.insert(line) {
            out.push_str(line);
            out.push('\n');
        }
    }
    if attr {
        out.push_str(
            "(* The attribute's value (meaningful where entity_has_attr holds). *)\nParameter entity_attr : Entity -> string -> string.\n",
        );
    }
    if contains {
        out.push_str(
            "(* s contains p as a contiguous part. *)\nDefinition text_contains (s p : string) : Prop :=\n  exists a b : string, s = (a ++ p ++ b)%string.\n",
        );
    }
    for e in effects {
        let _ = writeln!(out, "Parameter {e} : Entity -> string -> Prop.");
    }
    out
}

fn statute_defs(
    printer: &Printer,
    statute: &Statute,
    ident: &str,
    pre: &F,
    applies: &F,
) -> R<String> {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "(* Statute {}: {} *)",
        comment_text(&statute.id),
        comment_text(&statute.title)
    );
    let _ = writeln!(
        out,
        "Definition {ident}_preconditions (e : Entity) : Prop :=\n  {}.",
        printer.formula(pre)?
    );
    let _ = writeln!(
        out,
        "Definition {ident}_applies (e : Entity) : Prop :=\n  {}.",
        printer.formula(applies)?
    );
    let _ = writeln!(
        out,
        "Definition {ident}_effect (e : Entity) : Prop :=\n  {} e {}.",
        effect_name(&statute.effect.effect_type),
        printer.s(&statute.effect.description)?
    );
    let _ = writeln!(
        out,
        "(* Legal rule: where the statute applies, its effect follows. *)\nAxiom {ident}_rule : forall e : Entity, {ident}_applies e -> {ident}_effect e."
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
pub(crate) fn module(name: &str, statutes: &[Statute], strictness: Strictness) -> R<String> {
    let printer = Printer {
        strict: strictness != Strictness::Lenient,
    };
    let idents = statute_identifiers(statutes, strictness == Strictness::Lenient)?;
    let (lowering, lowered) = lower_statutes(statutes, strictness)?;
    let mut contains = false;
    for (p, a) in &lowered {
        for f in [p, a] {
            walk(f, &mut |x| contains |= matches!(x, F::Contains { .. }));
        }
    }
    let effects: BTreeSet<&'static str> = statutes
        .iter()
        .map(|s| effect_name(&s.effect.effect_type))
        .collect();
    let module = sanitize(name);
    let mut out = String::new();
    out.push_str(
        "(* Generated by legalis-core (formal_methods::CoqExporter). Conditions mean what\n   Condition::evaluate decides: _applies holds where the engine finds the statute in\n   force, every precondition true and every exception false. *)\n",
    );
    out.push_str("Require Import Coq.Strings.String.\nRequire Import Coq.NArith.NArith.\nOpen Scope string_scope.\nOpen Scope N_scope.\n\n");
    let _ = writeln!(out, "Module {module}.\n");
    out.push_str(&preamble(&lowering.sig, contains, &effects));
    out.push('\n');
    for ((statute, ident), (pre, applies)) in statutes.iter().zip(&idents).zip(&lowered) {
        out.push_str(&statute_defs(&printer, statute, ident, pre, applies)?);
        out.push('\n');
    }
    let _ = writeln!(out, "End {module}.");
    Ok(out)
}

/// One statute's definitions (without the preamble).
pub(crate) fn statute(statute: &Statute, strictness: Strictness) -> R<String> {
    let printer = Printer {
        strict: strictness != Strictness::Lenient,
    };
    let (_, lowered) = lower_statutes(std::slice::from_ref(statute), strictness)?;
    let (pre, applies) = lowered.first().cloned().unwrap_or((F::True, F::True));
    statute_defs(&printer, statute, &sanitize(&statute.id), &pre, &applies)
}

/// `T(condition)` as a proposition about `e`.
pub(crate) fn condition(condition: &Condition, strictness: Strictness) -> R<String> {
    let printer = Printer {
        strict: strictness != Strictness::Lenient,
    };
    let mut lowering = Lowering::new(CAPS, strictness);
    printer.formula(&lowering.lower(condition)?.t)
}
