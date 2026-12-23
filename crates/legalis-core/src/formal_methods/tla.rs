//! TLA+ output.
//!
//! The entity's facts are state variables that no action changes; the
//! variable `applied` is the set of statutes that have applied. Each
//! statute is an action guarded by its applicability (see [`super::ir`]):
//!
//! ```text
//! Apply_<id> == /\ Applies_<id> /\ "<id>" \notin applied
//!               /\ applied' = applied \cup {"<id>"} /\ UNCHANGED facts
//! Init == TypeOK /\ applied = {}
//! Next == Apply_<id1> \/ Apply_<id2> \/ ...
//! Spec == Init /\ [][Next]_vars
//! ```
//!
//! Text containment is defined with `SubSeq` (TLA+ strings are sequences).
//! TLA+ has no real arithmetic that TLC checks, so `Calculation`,
//! `Threshold`, `Fuzzy` and `Temporal` with a non-zero rate are opaque
//! facts (`entity_decided[...]`, `entity_holds[...]`, keyed by the
//! condition's text). String literals must be ASCII; the strict export
//! refuses other text. `Init` lets every fact range over its whole domain,
//! so model checking with TLC needs a model that narrows the domains. No
//! TLA+ tool runs in this crate's tests.

use super::ir::{
    BoolFact, Caps, Cmp, F, FormalExportError, IntFact, Lowering, Signature, Strictness, sanitize,
    statute_identifiers, walk,
};
use crate::Statute;
use std::collections::BTreeSet;
use std::fmt::Write as _;

type R<T> = Result<T, FormalExportError>;

const CAPS: Caps = Caps {
    reals: false,
    int_range: (i128::MIN, i128::MAX),
};

struct Printer {
    strict: bool,
}

impl Printer {
    fn s(&self, text: &str) -> R<String> {
        if self.strict && !text.is_ascii() {
            return Err(FormalExportError::Unrepresentable(text.to_string()));
        }
        let mut out = String::from("\"");
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                '\u{c}' => out.push_str("\\f"),
                // Other control characters and the Unicode line separators
                // could end the line inside the literal.
                c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' => {
                    if self.strict {
                        return Err(FormalExportError::Unrepresentable(text.to_string()));
                    }
                    out.push(' ');
                }
                c => out.push(c),
            }
        }
        out.push('"');
        Ok(out)
    }

    fn region_key(&self, t: &str, id: &str) -> R<String> {
        Ok(format!("<<{}, {}>>", self.s(t)?, self.s(id)?))
    }

    fn related_key(&self, t: &str, target: Option<&str>) -> R<String> {
        Ok(match target {
            Some(x) => format!("<<{}, {}>>", self.s(t)?, self.s(x)?),
            None => format!("<<{}>>", self.s(t)?),
        })
    }

    fn int_term(&self, fact: &IntFact) -> R<String> {
        Ok(match fact {
            IntFact::Age => "entity_age".into(),
            IntFact::Income => "entity_income".into(),
            IntFact::Residency => "entity_residency_months".into(),
            IntFact::Duration(u) => format!("entity_duration[{}]", self.s(&format!("{u:?}"))?),
            IntFact::Percent(c) => format!("entity_percentage[{}]", self.s(c)?),
            IntFact::Today => "entity_today".into(),
        })
    }

    fn formula(&self, f: &F) -> R<String> {
        Ok(match f {
            F::True => "TRUE".into(),
            F::False => "FALSE".into(),
            F::Bool(b) => match b {
                BoolFact::Has(k) => format!("entity_has[{}]", self.s(k)?),
                BoolFact::Region(t, id) => format!("entity_region[{}]", self.region_key(t, id)?),
                BoolFact::Related(t, target) => {
                    format!(
                        "entity_related[{}]",
                        self.related_key(t, target.as_deref())?
                    )
                }
                BoolFact::Decided(k) => format!("entity_decided[{}]", self.s(k)?),
                BoolFact::Holds(k) => format!("entity_holds[{}]", self.s(k)?),
                BoolFact::IsNum(k) => {
                    return Err(FormalExportError::Unsupported {
                        condition: format!("numeric attribute {k:?}"),
                        reason: "TLA+ output has no real numbers".into(),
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
                    Cmp::Ne => "#",
                };
                let v = if *value < 0 {
                    format!("(-{})", value.unsigned_abs())
                } else {
                    value.to_string()
                };
                format!("({} {op} {v})", self.int_term(fact)?)
            }
            F::StrEq { key, value } => {
                format!("(entity_attr[{}] = {})", self.s(key)?, self.s(value)?)
            }
            F::Contains { key, pattern } => format!(
                "TextContains(entity_attr[{}], {})",
                self.s(key)?,
                self.s(pattern)?
            ),
            F::Real { .. } => {
                return Err(FormalExportError::Unsupported {
                    condition: "real arithmetic".into(),
                    reason: "TLA+ output has no real numbers".into(),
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
            F::Not(x) => format!("~{}", self.formula(x)?),
        })
    }
}

fn set_of(items: Vec<String>) -> String {
    format!("{{{}}}", items.join(", "))
}

/// Variables and TypeOK conjuncts for the facts of `sig`.
fn facts(printer: &Printer, sig: &Signature) -> R<(Vec<String>, Vec<String>)> {
    let mut vars = BTreeSet::new();
    let mut type_ok = Vec::new();
    let mut units = BTreeSet::new();
    let mut percents = BTreeSet::new();
    for fact in &sig.ints {
        let (lo, hi) = fact.range();
        match fact {
            IntFact::Duration(u) => {
                units.insert(printer.s(&format!("{u:?}"))?);
            }
            IntFact::Percent(c) => {
                percents.insert(printer.s(c)?);
            }
            other => {
                let name = printer.int_term(other)?;
                type_ok.push(format!("{name} \\in {lo}..{hi}"));
                vars.insert(name);
            }
        }
    }
    let u32_max = u32::MAX;
    if !units.is_empty() {
        vars.insert("entity_duration".to_string());
        type_ok.push(format!(
            "entity_duration \\in [{} -> 0..{u32_max}]",
            set_of(units.into_iter().collect())
        ));
    }
    if !percents.is_empty() {
        vars.insert("entity_percentage".to_string());
        type_ok.push(format!(
            "entity_percentage \\in [{} -> 0..{u32_max}]",
            set_of(percents.into_iter().collect())
        ));
    }
    let (mut keys, mut regions, mut related, mut opaque) =
        (Vec::new(), Vec::new(), Vec::new(), BTreeSet::new());
    for fact in &sig.bools {
        match fact {
            BoolFact::Has(k) => keys.push(printer.s(k)?),
            BoolFact::Region(t, id) => regions.push(printer.region_key(t, id)?),
            BoolFact::Related(t, x) => related.push(printer.related_key(t, x.as_deref())?),
            BoolFact::Decided(k) | BoolFact::Holds(k) => {
                opaque.insert(printer.s(k)?);
            }
            BoolFact::IsNum(_) => {}
        }
    }
    if !keys.is_empty() {
        let keys = set_of(keys);
        vars.insert("entity_has".into());
        vars.insert("entity_attr".into());
        type_ok.push(format!("entity_has \\in [{keys} -> BOOLEAN]"));
        type_ok.push(format!("entity_attr \\in [{keys} -> STRING]"));
    }
    if !regions.is_empty() {
        vars.insert("entity_region".into());
        type_ok.push(format!(
            "entity_region \\in [{} -> BOOLEAN]",
            set_of(regions)
        ));
    }
    if !related.is_empty() {
        vars.insert("entity_related".into());
        type_ok.push(format!(
            "entity_related \\in [{} -> BOOLEAN]",
            set_of(related)
        ));
    }
    if !opaque.is_empty() {
        let keys = set_of(opaque.into_iter().collect());
        vars.insert("entity_decided".into());
        vars.insert("entity_holds".into());
        type_ok.push(format!("entity_decided \\in [{keys} -> BOOLEAN]"));
        type_ok.push(format!("entity_holds \\in [{keys} -> BOOLEAN]"));
    }
    Ok((vars.into_iter().collect(), type_ok))
}

/// A whole module.
pub(crate) fn module(name: &str, statutes: &[Statute], strictness: Strictness) -> R<String> {
    let printer = Printer {
        strict: strictness != Strictness::Lenient,
    };
    let idents = statute_identifiers(statutes, strictness == Strictness::Lenient)?;
    let mut lowering = Lowering::new(CAPS, strictness);
    let mut guards = Vec::with_capacity(statutes.len());
    for statute in statutes {
        guards.push(lowering.applies(statute)?);
    }
    let (fact_vars, mut type_ok) = facts(&printer, &lowering.sig)?;
    let mut contains = false;
    for g in &guards {
        walk(g, &mut |x| contains |= matches!(x, F::Contains { .. }));
    }
    let ids: Vec<String> = statutes
        .iter()
        .map(|s| printer.s(&s.id))
        .collect::<R<_>>()?;

    let mut out = String::new();
    let _ = writeln!(out, "---- MODULE {} ----", sanitize(name));
    out.push_str("EXTENDS Naturals, Integers, Sequences, TLC\n\n");
    out.push_str(
        "\\* Generated by legalis-core (formal_methods::TLAPlusExporter). The entity's facts\n\\* never change; `applied` is the set of statutes that have applied. A statute's\n\\* guard holds where Condition::evaluate finds it in force, every precondition true\n\\* and every exception false.\n\n",
    );
    let mut all_vars = fact_vars.clone();
    all_vars.push("applied".into());
    let _ = writeln!(out, "VARIABLES\n  {}\n", all_vars.join(",\n  "));
    let _ = writeln!(out, "facts == <<{}>>", fact_vars.join(", "));
    let _ = writeln!(out, "vars == <<{}>>\n", all_vars.join(", "));
    let _ = writeln!(out, "StatuteIds == {}\n", set_of(ids.clone()));
    if contains {
        out.push_str(
            "\\* s contains p as a contiguous part.\nTextContains(s, p) == \\E i \\in 0..(Len(s) - Len(p)) : SubSeq(s, i + 1, i + Len(p)) = p\n\n",
        );
    }
    type_ok.push("applied \\subseteq StatuteIds".into());
    let _ = writeln!(out, "TypeOK ==\n  /\\ {}\n", type_ok.join("\n  /\\ "));
    let mut effects = Vec::new();
    for ((statute, ident), (guard, id)) in statutes.iter().zip(&idents).zip(guards.iter().zip(&ids))
    {
        let _ = writeln!(
            out,
            "\\* Statute {}: {}",
            crate::text::comment_text(&statute.id),
            crate::text::comment_text(&statute.title)
        );
        let _ = writeln!(out, "Applies_{ident} == {}", printer.formula(guard)?);
        let _ = writeln!(
            out,
            "Apply_{ident} ==\n  /\\ Applies_{ident}\n  /\\ {id} \\notin applied\n  /\\ applied' = applied \\cup {{{id}}}\n  /\\ UNCHANGED facts\n"
        );
        effects.push(format!(
            "{id} :> {}",
            printer.s(&format!(
                "{:?}: {}",
                statute.effect.effect_type, statute.effect.description
            ))?
        ));
    }
    out.push_str("Init == TypeOK /\\ applied = {}\n\n");
    if idents.is_empty() {
        out.push_str("Next == UNCHANGED vars\n\n");
    } else {
        let actions: Vec<String> = idents.iter().map(|i| format!("Apply_{i}")).collect();
        let _ = writeln!(out, "Next == {}\n", actions.join(" \\/ "));
    }
    out.push_str("Spec == Init /\\ [][Next]_vars\n\n");
    out.push_str("\\* The effect of each statute (id :> effect), merged with @@.\n");
    if effects.is_empty() {
        out.push_str("Effects == <<>>\n");
    } else {
        let _ = writeln!(out, "Effects == {}", effects.join(" @@ "));
    }
    out.push_str("====\n");
    Ok(out)
}
