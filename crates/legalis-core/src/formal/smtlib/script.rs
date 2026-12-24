//! The SMT-LIB 2.6 text of a [`FlatProblem`].
//!
//! The script declares one constant per declaration (`x0`, `x1`, ...),
//! asserts its bounds, defines one nullary function per node (`t0`, `t1`,
//! ...; a definition is a macro, not an uninterpreted function), asserts
//! the axioms unnamed and the members named (`m0`, `m1`, ...), and ends
//! with `(check-sat)`. Fact names, axiom texts and member names appear
//! only in comments, made safe with the crate's comment rule, so no
//! attribute key can break the script. Integers are written exactly,
//! negative ones as `(- n)`.
//!
//! A chain of definitions is inlined by most readers, so a tall node is
//! introduced as a constant of its own with an equality axiom instead of
//! a definition ([`SCRIPT_DEFINITION_HEIGHT`]). That changes no answer: the
//! constant has exactly one possible value in every model.
//!
//! ```
//! use legalis_core::formal::lower;
//! use legalis_core::formal::smtlib::{script, FlatBuilder, ScriptOptions};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "g"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
//!     .with_precondition(Condition::age(ComparisonOp::LessThan, 16));
//! let lowered = lower(&[statute]).unwrap();
//! let spec = lowered.spec();
//! let mut builder = FlatBuilder::new(spec);
//! let applies = builder.formula(spec.statutes()[0].applies()).unwrap();
//! builder.member("the statute applies", applies).unwrap();
//! let text = script(&builder.finish().unwrap(), &ScriptOptions::default());
//! assert!(text.contains("(declare-const x1 Int)"));
//! assert!(text.contains(":named m0"));
//! assert!(text.trim_end().ends_with("(check-sat)"));
//! ```

use std::fmt::Write as _;

use super::flat::{FlatNode, FlatProblem, FlatRel, FlatTerm, FlatVar, SmtSort};
use crate::formal::Int;

/// The height above which a node is written as a constant with an
/// equality axiom rather than as a definition. Readers that inline
/// definitions (OxiZ among them, with a nesting budget of 1024) then never
/// see a term taller than this.
pub const SCRIPT_DEFINITION_HEIGHT: usize = 256;

/// What a script asks for besides `(check-sat)`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScriptOptions {
    logic: String,
    get_model: bool,
    get_unsat_core: bool,
    header: Vec<String>,
}

impl Default for ScriptOptions {
    /// Logic `ALL`, models and cores produced, nothing asked after
    /// `(check-sat)`.
    fn default() -> Self {
        Self {
            logic: "ALL".to_string(),
            get_model: false,
            get_unsat_core: false,
            header: Vec::new(),
        }
    }
}

impl ScriptOptions {
    /// The logic of `(set-logic ...)`; `ALL` by default. `QF_LIA` also
    /// covers every script this module writes. The text is written as
    /// given; only letters, digits and `_` are kept.
    #[must_use]
    pub fn with_logic(mut self, logic: &str) -> Self {
        self.logic = logic
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if self.logic.is_empty() {
            self.logic = "ALL".to_string();
        }
        self
    }

    /// Appends `(get-model)` after `(check-sat)`.
    #[must_use]
    pub fn with_get_model(mut self, yes: bool) -> Self {
        self.get_model = yes;
        self
    }

    /// Appends `(get-unsat-core)` after `(check-sat)`.
    #[must_use]
    pub fn with_get_unsat_core(mut self, yes: bool) -> Self {
        self.get_unsat_core = yes;
        self
    }

    /// Adds a comment line at the top of the script.
    #[must_use]
    pub fn with_comment(mut self, line: &str) -> Self {
        self.header.push(line.to_string());
        self
    }
}

fn int(n: Int) -> String {
    let v = n.get();
    if v < 0 {
        format!("(- {})", v.unsigned_abs())
    } else {
        v.to_string()
    }
}

fn var(v: FlatVar) -> String {
    format!("x{}", v.index())
}

fn node(n: FlatNode) -> String {
    format!("t{}", n.index())
}

fn comment(out: &mut String, text: &str) {
    let _ = writeln!(out, "; {}", crate::text::comment_text(text));
}

fn body(term: &FlatTerm) -> String {
    let list = |op: &str, items: &[FlatNode]| {
        let mut s = format!("({op}");
        for i in items {
            s.push(' ');
            s.push_str(&node(*i));
        }
        s.push(')');
        s
    };
    match term {
        FlatTerm::True => "true".to_string(),
        FlatTerm::False => "false".to_string(),
        FlatTerm::Var(v) => var(*v),
        FlatTerm::Code { var: v, code } => format!("(= {} {code})", var(*v)),
        FlatTerm::Linear { terms, rel, bound } => {
            let parts: Vec<String> = terms
                .iter()
                .map(|(v, c)| {
                    if c.get() == 1 {
                        var(*v)
                    } else {
                        format!("(* {} {})", int(*c), var(*v))
                    }
                })
                .collect();
            let sum = if parts.len() == 1 {
                parts.concat()
            } else {
                format!("(+ {})", parts.join(" "))
            };
            let op = match rel {
                FlatRel::Le => "<=",
                FlatRel::Eq => "=",
            };
            format!("({op} {sum} {})", int(*bound))
        }
        FlatTerm::Not(a) => format!("(not {})", node(*a)),
        FlatTerm::And(items) => list("and", items),
        FlatTerm::Or(items) => list("or", items),
    }
}

/// The SMT-LIB 2.6 script of `problem`.
///
/// Every node of the table is written, also nodes no assertion uses (a
/// split or blocked problem has none); the script is linear in the size of
/// the table.
#[must_use]
pub fn script(problem: &FlatProblem, options: &ScriptOptions) -> String {
    let mut out = String::new();
    comment(
        &mut out,
        "Legalis flat encoding (legalis_core::formal::smtlib)",
    );
    for line in &options.header {
        comment(&mut out, line);
    }
    let slice = problem.slice();
    comment(
        &mut out,
        &format!(
            "slice: {} of {} facts, {} of {} domain formulas",
            slice.facts_kept(),
            slice.facts_total(),
            slice.domain_kept(),
            slice.domain_total()
        ),
    );
    for a in problem.abstractions() {
        comment(&mut out, &format!("depends on abstraction {a}"));
    }
    for a in problem.assumptions() {
        comment(&mut out, &format!("holds only under the assumption: {a}"));
    }
    out.push_str("(set-option :produce-models true)\n");
    out.push_str("(set-option :produce-unsat-cores true)\n");
    let _ = writeln!(out, "(set-logic {})", options.logic);
    for (i, d) in problem.declarations().iter().enumerate() {
        let v = format!("x{i}");
        comment(&mut out, d.name());
        if d.omits_bounds() {
            comment(
                &mut out,
                "a bound of this fact is beyond 2^63 and left out (the problem is weaker)",
            );
        }
        let sort = match d.sort() {
            SmtSort::Bool => "Bool",
            SmtSort::Int => "Int",
        };
        let _ = writeln!(out, "(declare-const {v} {sort})");
        if let Some(lo) = d.lower() {
            let _ = writeln!(out, "(assert (<= {} {v}))", int(lo));
        }
        if let Some(hi) = d.upper() {
            let _ = writeln!(out, "(assert (<= {v} {}))", int(hi));
        }
    }
    // Heights as the reader will see them: a node written as a constant
    // counts as a leaf for the nodes above it.
    let mut seen: Vec<usize> = Vec::with_capacity(problem.terms().len());
    for (i, term) in problem.terms().iter().enumerate() {
        let of = |n: &FlatNode| seen.get(n.index()).copied().unwrap_or(0);
        let h = match term {
            FlatTerm::Not(a) => of(a) + 1,
            FlatTerm::And(items) | FlatTerm::Or(items) => {
                items.iter().map(of).max().unwrap_or(0) + 1
            }
            _ => 0,
        };
        let name = format!("t{i}");
        if h > SCRIPT_DEFINITION_HEIGHT {
            let _ = writeln!(out, "(declare-const {name} Bool)");
            let _ = writeln!(out, "(assert (= {name} {}))", body(term));
            seen.push(0);
        } else {
            let _ = writeln!(out, "(define-fun {name} () Bool {})", body(term));
            seen.push(h);
        }
    }
    for a in problem.axioms() {
        comment(&mut out, a.about());
        let _ = writeln!(out, "(assert {})", node(a.node()));
    }
    for (i, m) in problem.members().iter().enumerate() {
        comment(&mut out, &format!("m{i}: {}", m.name()));
        let _ = writeln!(out, "(assert (! {} :named m{i}))", node(m.node()));
    }
    out.push_str("(check-sat)\n");
    if options.get_model {
        out.push_str("(get-model)\n");
    }
    if options.get_unsat_core {
        out.push_str("(get-unsat-core)\n");
    }
    out
}
