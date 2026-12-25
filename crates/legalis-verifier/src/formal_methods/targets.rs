//! The consistency obligation printed for Coq, Isabelle/HOL, ACL2 and PVS.
//!
//! Every target prints the same formulas of the formal reading
//! ([`super::reading::Obligation`]): a fact is a variable (`v0`, `v1`, ...:
//! an integer for a number or a symbol code, a Boolean for a proposition),
//! a linear atom `sum(c * v) <= b` or `= b` is an integer comparison, and
//! the connectives are the target's. The statement says that values within
//! the ranges of the facts exist for which the domain formulas and "the
//! statute applies" hold.
//!
//! A generated file is a *prefix* that Legalis writes from the statute
//! alone (header, definitions, the statement) followed by a *body* (the
//! proof). Validation writes the prefix again and takes only the body from
//! the proof it is given (see [`super::external`]). With a witness case
//! the body instantiates the existential with the case's values and lets
//! the prover compute; without one it is the target's marker of an
//! unfinished proof, which validation rejects.

use super::reading::{Obligation, comment_safe, module_name, reachable};
use crate::error::VerifierError;
use legalis_core::Statute;
use legalis_core::formal::{Assignment, FactId, Formula, FormulaId, Int, Rel, Sort, Value};
use std::collections::HashMap;
use std::fmt::Write as _;

/// The most bytes one printed formula may take.
pub(crate) const MAX_FORMULA_TEXT: usize = 1 << 20;

/// The external targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Coq,
    Isabelle,
    Acl2,
    Pvs,
}

impl Target {
    /// The prover's name in messages.
    pub(crate) fn prover(self) -> &'static str {
        match self {
            Self::Coq => "Coq",
            Self::Isabelle => "Isabelle/HOL",
            Self::Acl2 => "ACL2",
            Self::Pvs => "PVS",
        }
    }

    /// The input file extension.
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Coq => "v",
            Self::Isabelle => "thy",
            Self::Acl2 => "lisp",
            Self::Pvs => "pvs",
        }
    }
}

/// A generated file.
pub(crate) struct Generated {
    /// The whole file.
    pub(crate) content: String,
    /// The part written from the statute alone (ends with the statement).
    pub(crate) prefix: String,
    /// The statement of the theorem.
    pub(crate) statement: String,
    /// The theorem's name.
    pub(crate) theorem: String,
    /// The module / theory / book name (also the file stem).
    pub(crate) module: String,
    /// The number of proof commands in the body.
    pub(crate) tactics: usize,
}

fn int_text(target: Target, value: i128) -> String {
    match target {
        Target::Acl2 => value.to_string(),
        _ if value < 0 => format!("({value})"),
        _ => value.to_string(),
    }
}

fn sum_text(
    target: Target,
    terms: &[(FactId, Int)],
    names: &HashMap<FactId, String>,
) -> Result<String, VerifierError> {
    let mut parts = Vec::with_capacity(terms.len());
    for (fact, coefficient) in terms {
        let name = names
            .get(fact)
            .ok_or_else(|| VerifierError::invalid_input("a formula refers to an unknown fact"))?;
        let c = coefficient.get();
        parts.push(match target {
            Target::Coq => {
                if c == 1 {
                    name.clone()
                } else {
                    format!("(Z.mul {} {name})", int_text(target, c))
                }
            }
            Target::Acl2 => {
                if c == 1 {
                    name.clone()
                } else {
                    format!("(* {c} {name})")
                }
            }
            Target::Isabelle | Target::Pvs => {
                if c == 1 {
                    name.clone()
                } else {
                    format!("{} * {name}", int_text(target, c))
                }
            }
        });
    }
    Ok(match (target, parts.len()) {
        (_, 0) => "0".to_string(),
        (_, 1) => parts.remove(0),
        (Target::Coq, _) => {
            let mut text = String::new();
            let last = parts.len() - 1;
            for part in &parts[..last] {
                let _ = write!(text, "(Z.add {part} ");
            }
            text.push_str(&parts[last]);
            text.push_str(&")".repeat(last));
            text
        }
        (Target::Acl2, _) => format!("(+ {})", parts.join(" ")),
        (Target::Isabelle | Target::Pvs, _) => format!("({})", parts.join(" + ")),
    })
}

fn connective(target: Target, and: bool, items: &[String]) -> String {
    if items.len() == 1 {
        return items[0].clone();
    }
    match target {
        Target::Coq => {
            let op = if and { "andb" } else { "orb" };
            let mut text = String::new();
            let last = items.len() - 1;
            for item in &items[..last] {
                let _ = write!(text, "({op} {item} ");
            }
            text.push_str(&items[last]);
            text.push_str(&")".repeat(last));
            text
        }
        Target::Acl2 => format!("({} {})", if and { "and" } else { "or" }, items.join(" ")),
        Target::Isabelle => format!("({})", items.join(if and { " & " } else { " | " })),
        Target::Pvs => format!("({})", items.join(if and { " AND " } else { " OR " })),
    }
}

fn constant(target: Target, value: bool) -> &'static str {
    match (target, value) {
        (Target::Coq, true) => "true",
        (Target::Coq, false) => "false",
        (Target::Acl2, true) => "t",
        (Target::Acl2, false) => "nil",
        (Target::Isabelle, true) => "True",
        (Target::Isabelle, false) => "False",
        (Target::Pvs, true) => "TRUE",
        (Target::Pvs, false) => "FALSE",
    }
}

fn compare(target: Target, left: &str, eq: bool, right: &str) -> String {
    match target {
        Target::Coq => format!("({} {left} {right})", if eq { "Z.eqb" } else { "Z.leb" }),
        Target::Acl2 => format!("({} {left} {right})", if eq { "equal" } else { "<=" }),
        Target::Isabelle | Target::Pvs => {
            format!("({left} {} {right})", if eq { "=" } else { "<=" })
        }
    }
}

fn negate(target: Target, item: &str) -> String {
    match target {
        Target::Coq => format!("(negb {item})"),
        Target::Acl2 => format!("(not {item})"),
        Target::Isabelle => format!("(~ {item})"),
        Target::Pvs => format!("(NOT {item})"),
    }
}

/// The formulas `roots` printed for `target`, one text per root, without
/// recursion: every reachable node is printed once, in ascending order.
fn formulas(
    target: Target,
    ob: &Obligation,
    roots: &[FormulaId],
    names: &HashMap<FactId, String>,
) -> Result<Vec<String>, VerifierError> {
    let pool = ob.spec.formulas();
    let mut text: HashMap<FormulaId, String> = HashMap::new();
    let get = |text: &HashMap<FormulaId, String>, id: &FormulaId| {
        text.get(id)
            .cloned()
            .ok_or_else(|| VerifierError::invalid_input("a formula refers to a later node"))
    };
    for id in reachable(&ob.spec, roots)? {
        let node = pool
            .node(id)
            .ok_or_else(|| VerifierError::invalid_input("a formula refers to a missing node"))?;
        let printed = match node {
            Formula::True => constant(target, true).to_string(),
            Formula::False => constant(target, false).to_string(),
            Formula::Prop(fact) => names.get(fact).cloned().ok_or_else(|| {
                VerifierError::invalid_input("a formula refers to an unknown fact")
            })?,
            Formula::Linear { terms, rel, bound } => {
                let sum = sum_text(target, terms, names)?;
                let eq = match rel {
                    Rel::Le => false,
                    Rel::Eq => true,
                    _ => {
                        return Err(VerifierError::unsupported(format!(
                            "a linear relation {rel:?} for {}",
                            target.prover()
                        )));
                    }
                };
                compare(target, &sum, eq, &int_text(target, bound.get()))
            }
            Formula::IsSymbol { fact, code } => {
                let name = names.get(fact).ok_or_else(|| {
                    VerifierError::invalid_input("a formula refers to an unknown fact")
                })?;
                compare(target, name, true, &code.to_string())
            }
            Formula::Not(a) => negate(target, &get(&text, a)?),
            Formula::And(items) | Formula::Or(items) => {
                let parts = items
                    .iter()
                    .map(|i| get(&text, i))
                    .collect::<Result<Vec<_>, _>>()?;
                connective(target, matches!(node, Formula::And(_)), &parts)
            }
            _ => {
                return Err(VerifierError::unsupported(format!(
                    "a formula node of a newer reading for {}",
                    target.prover()
                )));
            }
        };
        if printed.len() > MAX_FORMULA_TEXT {
            return Err(VerifierError::invalid_input(format!(
                "the printed obligation exceeds {MAX_FORMULA_TEXT} bytes"
            )));
        }
        text.insert(id, printed);
    }
    roots.iter().map(|r| get(&text, r)).collect()
}

/// One variable of the statement.
struct Binder {
    name: String,
    fact: FactId,
    boolean: bool,
    lower: i128,
    upper: i128,
    about: String,
}

fn binders(ob: &Obligation) -> Result<Vec<Binder>, VerifierError> {
    let schema = ob.spec.schema();
    ob.facts
        .iter()
        .enumerate()
        .map(|(i, fact)| {
            let f = schema.get(*fact).ok_or_else(|| {
                VerifierError::invalid_input("a formula refers to a missing fact")
            })?;
            let boolean = matches!(f.sort(), Sort::Prop);
            Ok(Binder {
                name: format!("v{i}"),
                fact: *fact,
                boolean,
                lower: f.lower().get(),
                upper: f.upper().get(),
                about: comment_safe(f.name()),
            })
        })
        .collect()
}

/// The range formulas of the numeric binders.
fn ranges(target: Target, binders: &[Binder]) -> Vec<String> {
    let mut out = Vec::new();
    for b in binders.iter().filter(|b| !b.boolean) {
        out.push(compare(target, &int_text(target, b.lower), false, &b.name));
        out.push(compare(target, &b.name, false, &int_text(target, b.upper)));
    }
    out
}

fn witness_value(
    target: Target,
    assignment: &Assignment,
    binder: &Binder,
) -> Result<String, VerifierError> {
    let value = assignment
        .get(binder.fact)
        .ok_or_else(|| VerifierError::invalid_input("the witness lacks a fact"))?;
    Ok(match (value, target) {
        (Value::Bool(b), Target::Isabelle) => format!("\"{}\"", constant(target, b)),
        (Value::Bool(b), Target::Pvs) => format!("\"{}\"", constant(target, b)),
        (Value::Bool(b), _) => constant(target, b).to_string(),
        (Value::Int(i), Target::Isabelle) => format!("\"{}::int\"", i.get()),
        (Value::Int(i), Target::Pvs) => format!("\"{}\"", i.get()),
        (Value::Int(i), _) => int_text(target, i.get()),
        _ => {
            return Err(VerifierError::unsupported(
                "a fact value of a newer reading",
            ));
        }
    })
}

fn header_lines(
    target: Target,
    statute: &Statute,
    ob: &Obligation,
    binders: &[Binder],
) -> Vec<String> {
    let mut lines = vec![
        "Generated by legalis-verifier: consistency of a statute (it can apply)".to_string(),
        format!("Statute ID: {}", comment_safe(&statute.id)),
        format!("Title: {}", comment_safe(&statute.title)),
    ];
    for b in binders {
        lines.push(format!("{} = {}", b.name, b.about));
    }
    for a in &ob.abstractions {
        lines.push(format!(
            "holds only modulo the abstraction {}",
            comment_safe(a)
        ));
    }
    for a in &ob.assumptions {
        lines.push(format!("cases restricted by: {}", comment_safe(a)));
    }
    lines
        .into_iter()
        .map(|l| match target {
            Target::Coq | Target::Isabelle => format!("(* {l} *)"),
            Target::Acl2 => format!("; {l}"),
            Target::Pvs => format!("  % {l}"),
        })
        .collect()
}

/// The file for `target`: the obligation of `statute`, proved from
/// `witness` when one is given (and `prove` is set), otherwise left
/// unfinished.
pub(crate) fn generate(
    target: Target,
    statute: &Statute,
    ob: &Obligation,
    witness: Option<&Assignment>,
) -> Result<Generated, VerifierError> {
    let module = module_name(&statute.id);
    let binders = binders(ob)?;
    let names: HashMap<FactId, String> = binders.iter().map(|b| (b.fact, b.name.clone())).collect();
    let mut roots = vec![ob.applies];
    roots.extend(ob.domain.iter().copied());
    let printed = formulas(target, ob, &roots, &names)?;
    let applies = printed[0].clone();
    let mut domain: Vec<String> = ranges(target, &binders);
    domain.extend(printed[1..].iter().cloned());
    let domain_text = if domain.is_empty() {
        constant(target, true).to_string()
    } else {
        connective(target, true, &domain)
    };
    let header = header_lines(target, statute, ob, &binders);
    let values = match witness {
        Some(w) => Some(
            binders
                .iter()
                .map(|b| witness_value(target, w, b))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        None => None,
    };
    let generated = match target {
        Target::Coq => coq(&module, &header, &binders, &domain_text, &applies, values),
        Target::Isabelle => isabelle(&module, &header, &binders, &domain_text, &applies, values),
        Target::Acl2 => acl2(&module, &header, &binders, &domain_text, &applies, values),
        Target::Pvs => pvs(&module, &header, &binders, &domain_text, &applies, values),
    };
    Ok(generated)
}

fn params(binders: &[Binder], int: &str, boolean: &str) -> String {
    binders
        .iter()
        .map(|b| format!("({} : {})", b.name, if b.boolean { boolean } else { int }))
        .collect::<Vec<_>>()
        .join(" ")
}

fn coq(
    module: &str,
    header: &[String],
    binders: &[Binder],
    domain: &str,
    applies: &str,
    values: Option<Vec<String>>,
) -> Generated {
    let theorem = format!("{module}_consistent");
    let args: Vec<&str> = binders.iter().map(|b| b.name.as_str()).collect();
    let call = |name: &str| {
        if args.is_empty() {
            name.to_string()
        } else {
            format!("({name} {})", args.join(" "))
        }
    };
    let p = params(binders, "Z", "bool");
    let mut prefix = header.join("\n");
    prefix.push_str("\n\nRequire Import Coq.ZArith.ZArith.\nRequire Import Coq.Bool.Bool.\nOpen Scope Z_scope.\n\n");
    let _ = writeln!(
        prefix,
        "Definition {module}_domain {p} : bool :=\n  {domain}.\n"
    );
    let _ = writeln!(
        prefix,
        "Definition {module}_applies {p} : bool :=\n  {applies}.\n"
    );
    let body = format!(
        "andb {} {} = true",
        call(&format!("{module}_domain")),
        call(&format!("{module}_applies"))
    );
    let statement = if binders.is_empty() {
        body
    } else {
        format!("exists {p}, {body}")
    };
    let _ = writeln!(prefix, "Theorem {theorem} : {statement}.");
    let (proof, tactics) = match values {
        Some(values) => {
            let mut proof = String::from("Proof.\n");
            if !values.is_empty() {
                let _ = writeln!(proof, "  exists {}.", values.join(", "));
            }
            proof.push_str("  vm_compute.\n  reflexivity.\nQed.\n");
            (proof, if values.is_empty() { 2 } else { 3 })
        }
        None => ("Proof.\nAdmitted.\n".to_string(), 0),
    };
    Generated {
        content: format!("{prefix}{proof}"),
        prefix,
        statement,
        theorem,
        module: module.to_string(),
        tactics,
    }
}

fn isabelle(
    module: &str,
    header: &[String],
    binders: &[Binder],
    domain: &str,
    applies: &str,
    values: Option<Vec<String>>,
) -> Generated {
    let theorem = format!("{module}_consistent");
    let mut prefix = format!("theory {module}\n  imports Main\nbegin\n\n");
    prefix.push_str(&header.join("\n"));
    prefix.push_str("\n\n");
    let quantified = binders
        .iter()
        .map(|b| format!("({}::{})", b.name, if b.boolean { "bool" } else { "int" }))
        .collect::<Vec<_>>()
        .join(" ");
    let inner = format!("{domain} & {applies}");
    let statement = if binders.is_empty() {
        format!("\"{inner}\"")
    } else {
        format!("\"EX {quantified}. {inner}\"")
    };
    let _ = write!(prefix, "theorem {theorem}:\n  {statement}\n");
    let (proof, tactics) = match values {
        Some(values) => {
            let mut proof = String::new();
            for v in &values {
                let _ = writeln!(proof, "  apply (rule exI[where x = {v}])");
            }
            proof.push_str("  apply simp\n  done\n");
            (proof, values.len() + 1)
        }
        None => ("  sorry\n".to_string(), 0),
    };
    Generated {
        content: format!("{prefix}{proof}\nend\n"),
        prefix,
        statement,
        theorem,
        module: module.to_string(),
        tactics,
    }
}

/// The ACL2 name of a module: lower case, `_` as `-`.
pub(crate) fn acl2_name(module: &str) -> String {
    module.to_ascii_lowercase().replace('_', "-")
}

fn acl2(
    module: &str,
    header: &[String],
    binders: &[Binder],
    domain: &str,
    applies: &str,
    values: Option<Vec<String>>,
) -> Generated {
    let base = acl2_name(module);
    let theorem = format!("{base}-consistent");
    let predicate = format!("{base}-consistent-p");
    let mut prefix = header.join("\n");
    prefix.push_str("\n\n(in-package \"ACL2\")\n\n");
    let mut guards: Vec<String> = binders
        .iter()
        .map(|b| {
            format!(
                "({} {})",
                if b.boolean { "booleanp" } else { "integerp" },
                b.name
            )
        })
        .collect();
    guards.push(domain.to_string());
    guards.push(applies.to_string());
    let body = format!("(and {})", guards.join(" "));
    let statement = if binders.is_empty() {
        body
    } else {
        let vars: Vec<&str> = binders.iter().map(|b| b.name.as_str()).collect();
        let _ = writeln!(
            prefix,
            "(defun-sk {predicate} ()\n  (exists ({}) {body}))\n",
            vars.join(" ")
        );
        format!("({predicate})")
    };
    let _ = write!(prefix, "(defthm {theorem}\n  {statement}");
    let (proof, tactics) = match values {
        Some(values) if !values.is_empty() => {
            let bindings: Vec<String> = binders
                .iter()
                .zip(&values)
                .map(|(b, v)| format!("({} {v})", b.name))
                .collect();
            (
                format!(
                    "\n  :hints ((\"Goal\" :use ((:instance {predicate}-suff {})))))\n",
                    bindings.join(" ")
                ),
                1,
            )
        }
        // A ground statement: ACL2 evaluates it.
        Some(_) => (")\n".to_string(), 0),
        // No witness: ACL2 is left to find one on its own.
        None => (")\n".to_string(), 0),
    };
    Generated {
        content: format!("{prefix}{proof}"),
        prefix,
        statement,
        theorem,
        module: module.to_string(),
        tactics,
    }
}

fn pvs(
    module: &str,
    header: &[String],
    binders: &[Binder],
    domain: &str,
    applies: &str,
    values: Option<Vec<String>>,
) -> Generated {
    let theorem = format!("{module}_consistent");
    let mut prefix = format!("{module}: THEORY\nBEGIN\n\n");
    prefix.push_str(&header.join("\n"));
    prefix.push_str("\n\n");
    let quantified = binders
        .iter()
        .map(|b| format!("{}: {}", b.name, if b.boolean { "bool" } else { "int" }))
        .collect::<Vec<_>>()
        .join(", ");
    let inner = format!("{domain} AND {applies}");
    let statement = if binders.is_empty() {
        inner
    } else {
        format!("EXISTS ({quantified}): {inner}")
    };
    let _ = write!(prefix, "  {theorem}: THEOREM\n    {statement}\n");
    let (proof, proved) = match values {
        Some(values) if !values.is_empty() => (
            format!(
                "\n  % proof: (then (inst + {}) (grind))\n",
                values.join(" ")
            ),
            true,
        ),
        Some(_) => ("\n  % proof: (grind)\n".to_string(), true),
        None => (String::new(), false),
    };
    Generated {
        content: format!("{prefix}{proof}\nEND {module}\n"),
        prefix,
        statement,
        theorem,
        module: module.to_string(),
        tactics: usize::from(proved),
    }
}

/// For the tests: variable names with their facts, domain text, "applies" text.
#[cfg(test)]
pub(crate) type PrintedObligation = (Vec<(String, FactId)>, String, String);

/// For the tests: the variable names, the domain text and the "applies"
/// text of the obligation for `target`.
#[cfg(test)]
pub(crate) fn texts(target: Target, ob: &Obligation) -> Result<PrintedObligation, VerifierError> {
    let binders = binders(ob)?;
    let names: HashMap<FactId, String> = binders.iter().map(|b| (b.fact, b.name.clone())).collect();
    let mut roots = vec![ob.applies];
    roots.extend(ob.domain.iter().copied());
    let printed = formulas(target, ob, &roots, &names)?;
    let mut domain: Vec<String> = ranges(target, &binders);
    domain.extend(printed[1..].iter().cloned());
    let domain_text = if domain.is_empty() {
        constant(target, true).to_string()
    } else {
        connective(target, true, &domain)
    };
    Ok((
        binders.iter().map(|b| (b.name.clone(), b.fact)).collect(),
        domain_text,
        printed[0].clone(),
    ))
}
