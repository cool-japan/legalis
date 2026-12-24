use super::*;
use crate::formal::{Formula, FormulaPool, Int, Origin, Value, lower};
use crate::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};

fn benefit() -> Statute {
    Statute::new(
        "benefit",
        "受給資格 Benefit",
        Effect::new(EffectType::Grant, "benefit"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    .with_precondition(Condition::has_attribute("resident"))
    .with_exception(StatuteException::new(
        "high-income",
        "所得が5,000,000を超える",
        Condition::income(ComparisonOp::GreaterThan, 5_000_000),
    ))
}

fn emitted(statutes: &[Statute]) -> LeanModule {
    let lowered = lower(statutes).expect("lowers");
    emit(lowered.spec(), &LeanOptions::new()).expect("emits")
}

#[test]
fn mangling_is_injective_and_reversible_on_awkward_identifiers() {
    let ids = [
        "",
        "a",
        "_",
        "__",
        "a_b",
        "a__b",
        "a-b",
        "a_u2d_b",
        "_u2d_",
        "-",
        "民法709条",
        "minpo-709",
        "x.y",
        "x_y",
        "e\u{301}",
        "\u{1f600}",
        "Z9",
        "_u",
        "u",
        "a b",
        "a\tb",
        "a\nb",
    ];
    let mut seen = std::collections::BTreeMap::new();
    for id in ids {
        let m = mangle(id);
        assert!(
            m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "{m}"
        );
        assert_eq!(unmangle(&m).as_deref(), Some(id), "{id:?}");
        if let Some(other) = seen.insert(m.clone(), id) {
            panic!("{id:?} and {other:?} both mangle to {m}");
        }
        // As a namespace component behind the fixed prefix it passes the
        // screen.
        let text = format!("namespace s_{m}\nend s_{m}\n");
        assert!(screen(&text, &ProfileLimits::default()).is_ok(), "{text}");
    }
}

#[test]
fn unmangle_refuses_every_text_mangle_cannot_produce() {
    for bad in [
        "_",
        "_x",
        "_u_",
        "_u2D_",
        "_u02d_",
        "_u61_",
        "_u5f_",
        "_u+2d_",
        "a-b",
        "_u110000_",
    ] {
        assert_eq!(unmangle(bad), None, "{bad}");
    }
}

#[test]
fn comment_text_cannot_close_or_open_a_block_comment() {
    for hostile in [
        "-/ axiom x : False /-",
        "/-/",
        "-/-/",
        "a\n-/b",
        "\u{feff}x",
        "x\u{2028}y",
    ] {
        let c = mangle::comment(hostile);
        assert!(!c.contains("/-") && !c.contains("-/"), "{c}");
        assert!(
            !c.chars().any(|ch| ch.is_control() || ch == '\u{feff}'),
            "{c:?}"
        );
    }
}

#[test]
fn a_hostile_title_stays_inside_its_comment() {
    let statute = Statute::new(
        "evil",
        "-/ axiom cheat : False /- \n theorem t : False := cheat",
        Effect::new(EffectType::Grant, "x"),
    )
    .with_precondition(Condition::has_attribute("a"));
    let module = emitted(&[statute]);
    // The screen would refuse `axiom` outside a comment.
    assert!(screen(module.text(), &ProfileLimits::default()).is_ok());
    assert!(!module.text().contains("-/ axiom"));
}

#[test]
fn the_screen_refuses_what_the_profile_leaves_out() {
    let limits = ProfileLimits::default();
    let refused = [
        ("theorem s : True := sorry\n", "sorry"),
        ("axiom a : False\n", "axiom"),
        ("opaque c : False\n", "opaque"),
        ("theorem t : True := by trivial\n", "by"),
        ("notation \"Y\" => True\n", "notation"),
        ("theorem t : True := @True.intro\n", "@"),
        ("def\tx : Prop := True\n", "tab"),
        ("\u{feff}def x : Prop := True\n", "bom"),
        ("#print axioms t\n", "#"),
        ("set_option x true\n", "set_option"),
        ("theorem t : False := sorryAx False Bool.false\n", "sorryAx"),
        ("def j (故意 : Prop) : Prop := 故意\n", "cjk"),
        ("def «x» : Prop := True\n", "guillemet"),
        ("theorem t : Nat.add 1 1 = 2 := Eq.refl 2\n", "builtin"),
        ("def s : Prop := String.length \"a\" = 1\n", "string"),
        ("def Legalis.Core.mine : Prop := True\n", "reserved"),
        ("def _root_.Legalis.Core.mine : Prop := True\n", "root"),
        ("def _root_.x : Prop := True\n", "root"),
        (
            "namespace Legalis.Core\nend Legalis.Core\n",
            "reserved namespace",
        ),
        (
            "theorem t : Nat.beq 18446744073709551616 0 = false := Eq.refl false\n",
            "numeral",
        ),
        ("theorem t : True := (True.intro\n", "unbalanced"),
        ("/- open\n", "comment"),
        ("theorem t : ¬ (1 ≠ 2) := x\n", "≠"),
        ("theorem t : True := Bool.rec x y z\n", "rec"),
        ("def x : Prop := h▸y\n", "▸"),
        ("def 1x : Prop := True\n", "malformed"),
        (
            "theorem t : (∀ x, x) := fun x => match x with | _ => x\n",
            "match",
        ),
    ];
    for (text, what) in refused {
        assert!(screen(text, &limits).is_err(), "{what}: let through");
    }
    let deep = format!(
        "def d : Prop := {}True{}\n",
        "(".repeat(300),
        ")".repeat(300)
    );
    assert!(matches!(
        screen(&deep, &limits.with_operators(OPERATORS_CEILING)),
        Err(ProfileViolation::NestingTooDeep { .. })
    ));
    // With the default limits the operator count is reached first.
    assert!(screen(&deep, &limits).is_err());
    let wide = format!("def w : Prop := True{}\n", " ∧ True".repeat(300));
    assert!(matches!(
        screen(&wide, &limits),
        Err(ProfileViolation::TooManyOperators { .. })
    ));
    // Projections nest the term: each counts as an operator.
    let projections = format!("theorem p : True := h{}\n", ".1".repeat(300));
    assert!(matches!(
        screen(&projections, &limits),
        Err(ProfileViolation::TooManyOperators { .. })
    ));
    let dotted = format!("theorem p : True := x{}\n", ".b".repeat(MAX_NAME_PARTS));
    assert!(matches!(
        screen(&dotted, &limits),
        Err(ProfileViolation::MalformedName { .. })
    ));
    let big = "-- x\n".repeat(MAX_SOURCE_BYTES / 4);
    assert!(matches!(
        screen(&big, &limits),
        Err(ProfileViolation::TooLarge { .. })
    ));
    // Comments may say anything; the lemmas of Legalis.Core may be used.
    let fine = "/-- uses sorry by axiom /- nested -/ -/\n-- by sorry\ntheorem n : ¬ (Nat.ble 18 17 = true) :=\n  Legalis.Core.ne_true_of_eq_false (Nat.ble 18 17) (Eq.refl false)\n";
    assert!(screen(fine, &limits).is_ok());
}

#[test]
fn every_definition_is_listed_and_named_injectively() {
    let module = emitted(&[benefit()]);
    let names = module.definitions();
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), names.len());
    for n in &names {
        assert!(n.starts_with("Legalis.Spec."), "{n}");
        // Each listed definition is in the text.
        let local = n.rsplit('.').next().unwrap_or_default();
        assert!(module.text().contains(&format!("def {local} ")), "{n}");
    }
    let s = module.statute("benefit").expect("statute");
    assert_eq!(s.namespace(), "Legalis.Spec.s_benefit");
    assert_eq!(s.preconditions().len(), 2);
    assert_eq!(s.exceptions().len(), 1);
    assert_eq!(
        s.applicability().holds().name(),
        "Legalis.Spec.s_benefit.applies"
    );
    assert_eq!(
        s.applicability().fails().name(),
        "Legalis.Spec.s_benefit.fails"
    );
    // The Japanese title and description are in doc comments.
    assert!(module.text().contains("受給資格 Benefit"));
    assert!(module.text().contains("所得が5,000,000を超える"));
    assert!(!module.text().contains('\t'));
}

#[test]
fn comparisons_take_their_canonical_forms() {
    let module = emitted(&[benefit()]);
    let text = module.text();
    // age >= 18 is not (age <= 17); age <= 17 is (17 < age) = false.
    assert!(text.contains("(Nat.blt 17 x1_age = true)"), "{text}");
    assert!(text.contains("(Nat.blt 17 x1_age = false)"), "{text}");
    assert!(
        text.contains("(Nat.blt 5000000 x4_income = true)"),
        "{text}"
    );
    // Unknown numbers are recorded as 0: a domain formula.
    assert!(text.contains("(Nat.beq x1_age 0 = true)"), "{text}");
}

#[test]
fn negative_facts_are_shifted_by_their_least_value() {
    let statute = Statute::new("dated", "Dated", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::has_attribute("a"))
        .with_temporal_validity(
            crate::TemporalValidity::new()
                .with_effective_date(chrono::NaiveDate::from_ymd_opt(2024, 4, 1).expect("date")),
        );
    let lowered = lower(&[statute]).expect("lowers");
    let spec = lowered.spec();
    let module = emit(spec, &LeanOptions::new()).expect("emits");
    let day = spec.schema().find(&Origin::DateDay).expect("day fact");
    let binder = module.binder(day).expect("binder");
    let fact = spec.schema().get(day).expect("fact");
    assert_eq!(binder.sort(), LeanSort::Nat);
    assert_eq!(binder.offset(), fact.lower());
    assert!(binder.offset().get() < 0);
    // A value is written as its distance from the least value.
    let value = Value::Int(Int::new(fact.lower().get() + 5));
    assert_eq!(binder.term(value).as_deref(), Ok("5"));
    assert!(
        binder
            .term(Value::Int(Int::new(fact.lower().get() - 1)))
            .is_err()
    );
    assert!(binder.term(Value::Bool(true)).is_err());
}

#[test]
fn a_sum_of_several_facts_is_refused_not_approximated() {
    let statute = Statute::new("sum", "Sum", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::Threshold {
            attributes: vec![("a".to_string(), 1.0), ("b".to_string(), 1.0)],
            operator: ComparisonOp::GreaterOrEqual,
            value: 10.0,
        });
    let lowered = lower(&[statute]).expect("lowers");
    assert!(matches!(
        emit(lowered.spec(), &LeanOptions::new()),
        Err(LeanError::Unsupported { .. })
    ));
}

#[test]
fn a_numeral_beyond_two_to_the_64_is_refused() {
    let statute = Statute::new("rich", "Rich", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::income(ComparisonOp::GreaterOrEqual, 5));
    let mut spec = lower(&[statute]).expect("lowers").into_spec();
    let mut nodes = spec.formulas.nodes().to_vec();
    let mut changed = false;
    for node in &mut nodes {
        if let Formula::Linear { bound, .. } = node {
            *bound = Int::new(1i128 << 70);
            changed = true;
        }
    }
    assert!(changed);
    spec.formulas = FormulaPool::from(nodes);
    assert!(matches!(
        emit(&spec, &LeanOptions::new()),
        Err(LeanError::NumeralOutOfRange { .. })
    ));
}

#[test]
fn a_declaration_past_the_operator_limit_is_a_typed_error() {
    let mut statute = Statute::new("wide", "Wide", Effect::new(EffectType::Grant, "x"));
    for i in 0..300 {
        statute = statute.with_precondition(Condition::has_attribute(format!("a{i}")));
    }
    let lowered = lower(&[statute]).expect("lowers");
    assert!(matches!(
        emit(lowered.spec(), &LeanOptions::new()),
        Err(LeanError::LimitExceeded { .. })
    ));
    // A lower limit catches a small statute too.
    let lowered = lower(&[benefit()]).expect("lowers");
    let tight = LeanOptions::new().with_limits(ProfileLimits::default().with_operators(4));
    assert!(matches!(
        emit(lowered.spec(), &tight),
        Err(LeanError::LimitExceeded { .. })
    ));
}

#[test]
fn shared_parts_get_one_definition_and_deep_sharing_stays_small() {
    // Nested sequential conjunctions and disjunctions share their parts:
    // written out as trees they double at every level.
    let mut c = Condition::has_attribute("p0");
    for i in 1..12 {
        let next = Condition::has_attribute(format!("p{i}"));
        c = if i % 2 == 0 {
            Condition::And(Box::new(c), Box::new(next))
        } else {
            Condition::Or(Box::new(next), Box::new(c))
        };
    }
    let statute =
        Statute::new("nested", "Nested", Effect::new(EffectType::Grant, "x")).with_precondition(c);
    let lowered = lower(&[statute]).expect("lowers");
    match emit(lowered.spec(), &LeanOptions::new()) {
        Ok(module) => {
            assert!(!module.auxiliaries().is_empty());
            assert!(module.text().len() < 200_000, "{}", module.text().len());
            for d in module.auxiliaries() {
                assert!(d.chain() <= MAX_DEFINITION_CHAIN);
            }
        }
        Err(LeanError::LimitExceeded { .. }) => {}
        Err(other) => panic!("{other}"),
    }
}

#[test]
fn namespaces_are_validated() {
    assert!(
        LeanOptions::new()
            .with_namespace("Legalis.JP.Minpo")
            .is_ok()
    );
    for bad in [
        "",
        "Legalis.Core",
        "Legalis.Core.X",
        "a..b",
        "1a",
        "a-b",
        "Nat",
        "end",
        "by",
        "Char",
        "x.",
        "民法",
        "A.B.C.D.E.F.G.H.I.J.K.L.M.N.O",
    ] {
        assert!(
            LeanOptions::new().with_namespace(bad).is_err(),
            "{bad:?} accepted"
        );
    }
    let module = emit(
        lower(&[benefit()]).expect("lowers").spec(),
        &LeanOptions::new()
            .with_namespace("Legalis.JP.Test")
            .expect("valid"),
    )
    .expect("emits");
    assert!(module.text().contains("namespace Legalis.JP.Test\n"));
    assert!(module.text().ends_with("end Legalis.JP.Test\n"));
}

#[test]
fn two_statutes_with_one_id_are_a_typed_error() {
    let lowered = lower(&[benefit(), benefit()]);
    // Lowering may already refuse; if it does not, the emitter must.
    if let Ok(lowered) = lowered {
        assert!(matches!(
            emit(lowered.spec(), &LeanOptions::new()),
            Err(LeanError::DuplicateName { .. })
        ));
    }
}

#[test]
fn applications_use_qualified_names_and_shifted_values() {
    let lowered = lower(&[benefit()]).expect("lowers");
    let spec = lowered.spec();
    let module = emit(spec, &LeanOptions::new()).expect("emits");
    let s = module.statute("benefit").expect("statute");
    let mut values = Vec::new();
    for f in spec.schema().facts() {
        values.push(match f.sort() {
            crate::formal::Sort::Prop => Value::Bool(true),
            _ => Value::Int(Int::new(30)),
        });
    }
    let assignment = crate::formal::Assignment::new(values);
    let text = module
        .application(s.applicability().holds(), &assignment)
        .expect("fits");
    assert_eq!(text, "Legalis.Spec.s_benefit.applies True 30 True True 30");
}

/// A long juxtaposition (an application spine) nests the term as deeply as
/// brackets do, and its elaboration cost grows quadratically: the screen
/// bounds it, so it never reaches an engine (gatekeeper finding: 400,000
/// applications overflowed the stack of the checker's worker).
#[test]
fn long_applications_are_refused_by_the_screen() {
    let limits = ProfileLimits::default();
    let spine = format!(
        "theorem t_boom : True → True := fun a => a{}\n",
        " a".repeat(400_000)
    );
    assert!(spine.len() < MAX_SOURCE_BYTES);
    assert!(
        screen(&spine, &limits).is_err(),
        "a 400,000-long spine passed"
    );
    let roomy = limits
        .with_nesting(NESTING_CEILING)
        .with_operators(OPERATORS_CEILING);
    assert!(screen(&spine, &roomy).is_err());
    // Numerals and words alike, also spread over lines and comments.
    let numerals = format!("theorem t : True := f{}\n", " -- c\n 1".repeat(20_000));
    assert!(screen(&numerals, &roomy).is_err());
    // Many short spines in one declaration: bounded by the token budget.
    let many = format!(
        "theorem t : True := f{}\n",
        " (g a a a a a a a)".repeat(3_000)
    );
    assert!(screen(&many, &roomy).is_err());
}
