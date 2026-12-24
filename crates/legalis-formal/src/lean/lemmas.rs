//! The lemmas of `Legalis.Core`, built as kernel terms.
//!
//! OxiLean 0.1.7 cannot prove `false ≠ true` in surface syntax (no recursor
//! application elaborates), so a comparison that is false could not be
//! refuted. The two lemmas below fill that gap. They are written here as
//! kernel terms and admitted only through the kernel's checking entry
//! point, `check_declaration`: the kernel type-checks the proof term
//! against the statement, exactly as for any declaration, and the lemmas
//! use no axiom. (The unchecked insertion call of the environment is never
//! used.) The same statements are defined in ordinary Lean in
//! `legalis_core::formal::lean::LEAN4_SUPPORT` for Lean 4.

use oxilean_kernel::{BinderInfo, Declaration, Environment, Expr, Level, Name, Node};

/// A Core lemma the kernel refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LemmaError {
    pub(crate) lemma: String,
    pub(crate) detail: String,
}

// Prelude constants carry single-component names (`Name::str("Bool.false")`
// prints as `Bool.false`); a hierarchical name would not be found.
fn constant(name: &str) -> Expr {
    Expr::Const(Name::str(name), vec![])
}

/// A constant with one universe argument, at level 1 (`Bool : Type`).
fn constant1(name: &str) -> Expr {
    Expr::Const(Name::str(name), vec![Level::succ(Level::zero())])
}

fn app(f: Expr, args: Vec<Expr>) -> Expr {
    args.into_iter()
        .fold(f, |acc, a| Expr::App(Node::new(acc), Node::new(a)))
}

fn lam(name: &str, ty: Expr, body: Expr) -> Expr {
    Expr::Lam(
        BinderInfo::Default,
        Name::str(name),
        Node::new(ty),
        Node::new(body),
    )
}

fn pi(name: &str, ty: Expr, body: Expr) -> Expr {
    Expr::Pi(
        BinderInfo::Default,
        Name::str(name),
        Node::new(ty),
        Node::new(body),
    )
}

fn eq_bool(a: Expr, b: Expr) -> Expr {
    app(constant1("Eq"), vec![constant("Bool"), a, b])
}

fn not(p: Expr) -> Expr {
    app(constant("Not"), vec![p])
}

/// `fun x : Bool => Bool.rec (motive := fun _ => Prop) False True x`: the
/// proposition `True` at `true` and `False` at `false`.
fn bool_to_prop() -> Expr {
    let motive = lam("_", constant("Bool"), Expr::Sort(Level::zero()));
    lam(
        "x",
        constant("Bool"),
        app(
            constant1("Bool.rec"),
            vec![motive, constant("False"), constant("True"), Expr::BVar(0)],
        ),
    )
}

/// From a proof of `true = false` (given as a term under the binders of the
/// lemma), a proof of `False`: transport `True.intro` along it.
fn absurd_from(true_eq_false: Expr) -> Expr {
    app(
        constant1("Eq.subst"),
        vec![
            constant("Bool"),
            bool_to_prop(),
            constant("Bool.true"),
            constant("Bool.false"),
            true_eq_false,
            constant("True.intro"),
        ],
    )
}

/// `Legalis.Core.ne_true_of_eq_false : ∀ b : Bool, b = false → ¬ (b = true)`.
pub(crate) fn ne_true_of_eq_false() -> Declaration {
    lemma(
        "Legalis.Core.ne_true_of_eq_false",
        constant("Bool.false"),
        constant("Bool.true"),
        false,
    )
}

/// `Legalis.Core.ne_false_of_eq_true : ∀ b : Bool, b = true → ¬ (b = false)`.
pub(crate) fn ne_false_of_eq_true() -> Declaration {
    lemma(
        "Legalis.Core.ne_false_of_eq_true",
        constant("Bool.true"),
        constant("Bool.false"),
        true,
    )
}

/// `∀ b : Bool, b = given → ¬ (b = refuted)` with its proof. Under the
/// binders `b` (#2), `h : b = given` (#1) and `k : b = refuted` (#0) the
/// proof builds `true = false` from `h` and `k`.
fn lemma(name: &str, given: Expr, refuted: Expr, given_is_true: bool) -> Declaration {
    lemma_with(
        name,
        given.clone(),
        refuted.clone(),
        given,
        refuted,
        given_is_true,
    )
}

/// As [`lemma`], but with the statement over `stated_given` /
/// `stated_refuted`, so a test can pair a proof with a wrong statement.
fn lemma_with(
    name: &str,
    stated_given: Expr,
    stated_refuted: Expr,
    given: Expr,
    refuted: Expr,
    given_is_true: bool,
) -> Declaration {
    let ty = pi(
        "b",
        constant("Bool"),
        pi(
            "h",
            eq_bool(Expr::BVar(0), stated_given),
            not(eq_bool(Expr::BVar(1), stated_refuted)),
        ),
    );
    let b = || Expr::BVar(2);
    let true_eq_false = if given_is_true {
        // h : b = true, k : b = false  =>  trans (symm h) k : true = false
        let symm = app(
            constant1("Eq.symm"),
            vec![constant("Bool"), b(), constant("Bool.true"), Expr::BVar(1)],
        );
        app(
            constant1("Eq.trans"),
            vec![
                constant("Bool"),
                constant("Bool.true"),
                b(),
                constant("Bool.false"),
                symm,
                Expr::BVar(0),
            ],
        )
    } else {
        // h : b = false, k : b = true  =>  trans (symm k) h : true = false
        let symm = app(
            constant1("Eq.symm"),
            vec![constant("Bool"), b(), constant("Bool.true"), Expr::BVar(0)],
        );
        app(
            constant1("Eq.trans"),
            vec![
                constant("Bool"),
                constant("Bool.true"),
                b(),
                constant("Bool.false"),
                symm,
                Expr::BVar(1),
            ],
        )
    };
    let val = lam(
        "b",
        constant("Bool"),
        lam(
            "h",
            eq_bool(Expr::BVar(0), given),
            lam(
                "k",
                eq_bool(Expr::BVar(1), refuted),
                absurd_from(true_eq_false),
            ),
        ),
    );
    Declaration::Theorem {
        name: Name::str(name),
        univ_params: vec![],
        ty,
        val,
    }
}

/// The lemmas, in the order they are installed.
pub(crate) fn core_lemmas() -> [Declaration; 2] {
    [ne_true_of_eq_false(), ne_false_of_eq_true()]
}

/// Adds the Core lemmas to `env`, each through the kernel check.
pub(crate) fn install(env: &mut Environment) -> Result<(), LemmaError> {
    for declaration in core_lemmas() {
        let lemma = declaration.name().to_string();
        oxilean_kernel::check_declaration(env, declaration).map_err(|e| LemmaError {
            lemma,
            detail: format!("{e:?}"),
        })?;
    }
    Ok(())
}

/// Wrong variants of each lemma, for the tests that show the kernel
/// refuses them: each proof paired with a statement it does not prove.
#[cfg(test)]
pub(crate) fn wrong_variants() -> Vec<Declaration> {
    vec![
        // ∀ b, b = true → ¬ (b = true), with the proof of ne_true_of_eq_false.
        lemma_with(
            "Legalis.Core.wrong_ne_true_of_eq_false",
            constant("Bool.true"),
            constant("Bool.true"),
            constant("Bool.false"),
            constant("Bool.true"),
            false,
        ),
        // ∀ b, b = false → ¬ (b = false), with the proof of ne_false_of_eq_true.
        lemma_with(
            "Legalis.Core.wrong_ne_false_of_eq_true",
            constant("Bool.false"),
            constant("Bool.false"),
            constant("Bool.true"),
            constant("Bool.false"),
            true,
        ),
        // The right statement of ne_true_of_eq_false with the hypotheses of
        // the proof swapped: the proof term does not type-check.
        lemma_with(
            "Legalis.Core.swapped_ne_true_of_eq_false",
            constant("Bool.false"),
            constant("Bool.true"),
            constant("Bool.false"),
            constant("Bool.true"),
            true,
        ),
    ]
}
