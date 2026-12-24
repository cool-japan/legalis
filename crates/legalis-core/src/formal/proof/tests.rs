//! Tests of the generator that need no kernel: what is claimed, when a
//! script is refused, the shape and the size of what is written. That the
//! scripts check - and that wrong ones do not - is tested with the kernel
//! in `legalis-formal` (`tests/proof_*.rs`).

use std::collections::HashMap;

use super::goal::Measure;
use super::{
    Closing, MAX_PROPOSITION_NODES, Part, ProofError, ProofOptions, ProofScript, Proposition,
    Prover, Role,
};
use crate::formal::lean::{LeanModule, LeanOptions, ProfileLimits, emit, screen};
use crate::formal::{
    Assignment, FormalSpec, Int, Origin, Statement, StatuteRef, Value, from_context, lower,
};
use crate::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException,
};

fn benefit(id: &str, age: u32) -> Statute {
    Statute::new(id, "Benefit", Effect::new(EffectType::Grant, "benefit"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, age))
        .with_precondition(Condition::has_attribute("resident"))
        .with_exception(StatuteException::new(
            "high-income",
            "income above 5,000,000",
            Condition::income(ComparisonOp::GreaterThan, 5_000_000),
        ))
}

fn minpo_709() -> Statute {
    let yes = |k: &str| Condition::attribute_equals(k, "true");
    Statute::new(
        "minpo-709",
        "民法第709条",
        Effect::new(EffectType::Obligation, "損害賠償責任"),
    )
    .with_precondition(Condition::Or(
        Box::new(yes("intent")),
        Box::new(yes("negligence")),
    ))
    .with_precondition(yes("infringement"))
    .with_precondition(yes("causation"))
    .with_precondition(yes("damages_exist"))
    .with_exception(StatuteException::new(
        "minpo-720",
        "正当防衛",
        yes("self_defense"),
    ))
}

/// Alternating `∧` / `∨` over seven attributes, and a negated disjunction
/// of two comparisons: shared parts, negations and numbers together.
fn nested() -> Statute {
    let mut c = Condition::has_attribute("p0");
    for i in 1..7 {
        let next = Condition::has_attribute(format!("p{i}"));
        c = if i % 2 == 0 {
            Condition::And(Box::new(c), Box::new(next))
        } else {
            Condition::Or(Box::new(next), Box::new(c))
        };
    }
    Statute::new("nested", "Nested", Effect::new(EffectType::Grant, "x"))
        .with_precondition(c)
        .with_precondition(Condition::Not(Box::new(Condition::Or(
            Box::new(Condition::age(ComparisonOp::LessThan, 18)),
            Box::new(Condition::income(ComparisonOp::GreaterThan, 100)),
        ))))
}

struct World {
    statutes: Vec<Statute>,
    spec: FormalSpec,
    module: LeanModule,
}

fn world(statutes: Vec<Statute>) -> World {
    let lowered = lower(&statutes).expect("lowers");
    let spec = lowered.into_spec();
    let module = emit(&spec, &LeanOptions::new()).expect("emits");
    World {
        statutes,
        spec,
        module,
    }
}

impl World {
    fn prover(&self) -> Prover<'_> {
        Prover::new(&self.spec, &self.module).expect("the module is the text of the specification")
    }

    fn case(&self, attributes: &[(&str, &str)]) -> Assignment {
        let attributes: HashMap<String, String> = attributes
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        from_context(&self.spec, &AttributeBasedContext::new(attributes)).expect("a case")
    }

    fn reference(&self, index: usize) -> StatuteRef {
        StatuteRef::of(&self.statutes[index]).expect("digest")
    }
}

/// What every script must satisfy without a kernel: it is in the profile,
/// within the limits, its theorems refer only to earlier ones, and the
/// measure the generator uses is the count of the screen.
fn well_formed(script: &ProofScript, module: &LeanModule, limits: &ProfileLimits) {
    let source = module.with_theorems(&script.text());
    screen(
        &source,
        &ProfileLimits::default()
            .with_operators(4096)
            .with_nesting(1024),
    )
    .expect("in the profile");
    let mut declared: Vec<&str> = Vec::new();
    for theorem in script.theorems() {
        let report = screen(&theorem.text(), limits)
            .unwrap_or_else(|e| panic!("{}: {e}\n{}", theorem.name(), theorem.text()));
        let measure = theorem.measure();
        assert_eq!(
            report.max_operators as u64,
            measure.ops,
            "{}",
            theorem.text()
        );
        assert_eq!(
            report.max_nesting as u64,
            measure.depth,
            "{}",
            theorem.text()
        );
        // Every theorem of the script named in the proof is declared before.
        let prefix = format!("{}.t_", module.namespace());
        for (at, _) in theorem.proof().match_indices(&prefix) {
            let used: String = theorem.proof()[at..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                .collect();
            assert!(
                declared.contains(&used.as_str()),
                "{used} is used in {} before it is declared",
                theorem.name()
            );
        }
        assert!(!declared.contains(&theorem.qualified_name()));
        declared.push(theorem.qualified_name());
        assert!(!theorem.proof().contains("sorry"));
        assert!(!theorem.proof().contains("rfl"));
    }
}

// ---------------------------------------------------------------------
// What is claimed.

#[test]
fn the_statement_is_derived_from_the_specification_and_the_case_only_fills_arguments() {
    let w = world(vec![benefit("benefit", 18)]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    let s = "Legalis.Spec.s_benefit";
    let binders = "x0_age_known x1_age x2_attr_present_resident x3_income_known x4_income";
    assert_eq!(
        claim.closed_statement(),
        format!(
            "∃ x0_age_known : Prop, ∃ x1_age : Nat, ∃ x2_attr_present_resident : Prop, \
             ∃ x3_income_known : Prop, ∃ x4_income : Nat, \
             ((Nat.blt 4294967295 x1_age = false) ∧ \
             (Nat.blt 18446744073709551615 x4_income = false) ∧ \
             ({s}.domain {binders}) ∧ ({s}.applies {binders}))"
        )
    );
    let case = w.case(&[("age", "30"), ("income", "1000"), ("resident", "yes")]);
    assert_eq!(
        claim.instance_statement(&case).expect("instance"),
        format!(
            "((Nat.blt 4294967295 30 = false) ∧ (Nat.blt 18446744073709551615 1000 = false) ∧ \
             ({s}.domain True 30 True True 1000) ∧ ({s}.applies True 30 True True 1000))"
        )
    );
    assert!(!claim.is_universal());
    assert_eq!(claim.statutes(), ["benefit".to_string()]);
    assert!(claim.abstractions().is_empty());
    assert_eq!(
        claim.witness(&case).expect("witness"),
        ["True", "30", "True", "True", "1000"]
    );
}

#[test]
fn each_statement_kind_says_what_its_witness_check_asks() {
    let w = world(vec![benefit("benefit", 18), benefit("benefit-v2", 20)]);
    let prover = w.prover();
    let a = "Legalis.Spec.s_benefit";
    let b = "Legalis.Spec.s_benefit_u2d_v2";
    let x = "x0_age_known x1_age x2_attr_present_resident x3_income_known x4_income";
    let body = |statement: &Statement| {
        let claim = prover.claim(statement).expect("claim");
        let text = claim.closed_statement().to_string();
        let frame = format!("({a}.domain {x}) ∧ ");
        let at = text
            .find(&frame)
            .expect("the domain is part of every claim");
        text[at + frame.len()..].to_string()
    };
    assert_eq!(
        body(&Statement::ElementNecessary {
            statute: w.reference(0),
            precondition: 1
        }),
        format!(
            "({a}.in_force_holds {x}) ∧ ({a}.pre1_fails {x}) ∧ ({a}.pre0_holds {x}) ∧ \
             ({a}.exc0_fails {x}) ∧ ({a}.fails {x}))"
        )
    );
    assert_eq!(
        body(&Statement::ExceptionDefeats {
            statute: w.reference(0),
            exception: "high-income".to_string()
        }),
        format!(
            "({a}.in_force_holds {x}) ∧ ({a}.pre0_holds {x}) ∧ ({a}.pre1_holds {x}) ∧ \
             ({a}.exc0_holds {x}) ∧ ({a}.fails {x}))"
        )
    );
    assert_eq!(
        body(&Statement::AmendmentDiffers {
            before: w.reference(0),
            after: w.reference(1)
        }),
        format!(
            "({b}.domain {x}) ∧ (¬ ((({a}.applies {x}) ↔ ({b}.applies {x})) ∧ \
             (({a}.fails {x}) ↔ ({b}.fails {x})))))"
        )
    );
    let equivalent = prover
        .claim(&Statement::Equivalent {
            first: w.reference(0),
            second: w.reference(1),
        })
        .expect("claim");
    assert!(equivalent.is_universal());
    assert_eq!(
        equivalent.closed_statement(),
        format!(
            "∀ (x0_age_known : Prop) (x1_age : Nat) (x2_attr_present_resident : Prop) \
             (x3_income_known : Prop) (x4_income : Nat), ((({a}.applies {x}) ↔ ({b}.applies {x})) ∧ \
             (({a}.fails {x}) ↔ ({b}.fails {x})))"
        )
    );
    let dead = prover
        .claim(&Statement::Dead {
            statute: w.reference(0),
        })
        .expect("claim");
    assert!(
        dead.closed_statement()
            .ends_with(&format!(", ({a}.applies {x}) → False"))
    );
}

#[test]
fn a_statement_that_does_not_bind_is_refused() {
    let w = world(vec![benefit("benefit", 18), benefit("benefit-v2", 20)]);
    let prover = w.prover();
    // The same id with other content is another statute.
    let other = StatuteRef::of(&benefit("benefit", 19)).expect("digest");
    assert!(matches!(
        prover.claim(&Statement::CanApply { statute: other }),
        Err(ProofError::Unbound { .. })
    ));
    assert!(matches!(
        prover.claim(&Statement::ElementNecessary {
            statute: w.reference(0),
            precondition: 2
        }),
        Err(ProofError::Unbound { .. })
    ));
    assert!(matches!(
        prover.claim(&Statement::ExceptionDefeats {
            statute: w.reference(0),
            exception: "no-such".to_string()
        }),
        Err(ProofError::Unbound { .. })
    ));
    // Both grant the same benefit: their effects are not opposite.
    assert!(matches!(
        prover.claim(&Statement::OppositeEffectsOverlap {
            first: w.reference(0),
            second: w.reference(1)
        }),
        Err(ProofError::EffectsNotOpposite { .. })
    ));
    assert!(matches!(
        prover.claim_some_case(&Proposition::holds(5, Part::Applicability)),
        Err(ProofError::Unbound { .. })
    ));
    assert!(matches!(
        prover.claim_some_case(&Proposition::holds(0, Part::Exception(3))),
        Err(ProofError::Unbound { .. })
    ));
}

#[test]
fn a_module_of_another_specification_is_refused() {
    let a = world(vec![benefit("benefit", 18)]);
    let b = world(vec![benefit("benefit", 21)]);
    let c = world(vec![minpo_709()]);
    assert!(matches!(
        Prover::new(&a.spec, &b.module),
        Err(ProofError::ModuleMismatch { .. })
    ));
    assert!(matches!(
        Prover::new(&a.spec, &c.module),
        Err(ProofError::ModuleMismatch { .. })
    ));
    assert!(Prover::new(&a.spec, &a.module).is_ok());
}

// ---------------------------------------------------------------------
// Scripts.

/// Every "in some case" statement of the benefit statutes with a case that
/// shows it.
fn benefit_claims(w: &World) -> Vec<(Statement, Assignment)> {
    let adult = w.case(&[("age", "30"), ("income", "1000"), ("resident", "yes")]);
    let child = w.case(&[("age", "12"), ("income", "1000"), ("resident", "yes")]);
    let abroad = w.case(&[("age", "30"), ("income", "1000")]);
    let rich = w.case(&[("age", "30"), ("income", "9000000"), ("resident", "yes")]);
    let nineteen = w.case(&[("age", "19"), ("income", "0"), ("resident", "yes")]);
    let s = w.reference(0);
    vec![
        (Statement::CanApply { statute: s.clone() }, adult),
        (
            Statement::CanFailToApply { statute: s.clone() },
            child.clone(),
        ),
        (
            Statement::ElementNecessary {
                statute: s.clone(),
                precondition: 0,
            },
            child,
        ),
        (
            Statement::ElementNecessary {
                statute: s.clone(),
                precondition: 1,
            },
            abroad,
        ),
        (
            Statement::ExceptionDefeats {
                statute: s.clone(),
                exception: "high-income".to_string(),
            },
            rich,
        ),
        (
            Statement::AmendmentDiffers {
                before: s,
                after: w.reference(1),
            },
            nineteen,
        ),
    ]
}

#[test]
fn every_statement_kind_has_a_well_formed_script() {
    let w = world(vec![benefit("benefit", 18), benefit("benefit-v2", 20)]);
    let prover = w.prover();
    for (statement, case) in benefit_claims(&w) {
        let claim = prover.claim(&statement).expect("claim");
        let script = prover
            .prove(&claim, &case, &ProofOptions::new())
            .unwrap_or_else(|e| panic!("{statement:?}: {e}"));
        well_formed(&script, &w.module, &ProfileLimits::default());
        let instance = script.instance().expect("an instance theorem");
        assert_eq!(instance.role(), Role::Instance);
        assert_eq!(
            instance.statement(),
            claim.instance_statement(&case).expect("instance")
        );
        let existential = script.existential().expect("five binders: stated");
        assert_eq!(existential.statement(), claim.closed_statement());
        assert_eq!(script.closing(), &Closing::Stated);
        assert_eq!(script.conclusion().role(), Role::Existential);
        assert!(!script.is_split());
        assert_eq!(script.len(), script.theorems().count());
        assert!(script.universal().is_none());
    }
}

#[test]
fn article_709_and_its_exception_have_well_formed_scripts() {
    let w = world(vec![minpo_709()]);
    let prover = w.prover();
    let s = w.reference(0);
    let all = [
        ("intent", "true"),
        ("infringement", "true"),
        ("causation", "true"),
        ("damages_exist", "true"),
    ];
    let without = |k: &str| -> Vec<(&str, &str)> {
        all.iter().copied().filter(|(key, _)| *key != k).collect()
    };
    let mut claims = vec![
        (Statement::CanApply { statute: s.clone() }, w.case(&all)),
        (
            Statement::CanFailToApply { statute: s.clone() },
            w.case(&[]),
        ),
    ];
    for (i, key) in ["intent", "infringement", "causation", "damages_exist"]
        .iter()
        .enumerate()
    {
        claims.push((
            Statement::ElementNecessary {
                statute: s.clone(),
                precondition: i as u32,
            },
            w.case(&without(key)),
        ));
    }
    let mut defended = all.to_vec();
    defended.push(("self_defense", "true"));
    claims.push((
        Statement::ExceptionDefeats {
            statute: s,
            exception: "minpo-720".to_string(),
        },
        w.case(&defended),
    ));
    for (statement, case) in claims {
        let claim = prover.claim(&statement).expect("claim");
        let script = prover
            .prove(&claim, &case, &ProofOptions::new())
            .unwrap_or_else(|e| panic!("{statement:?}: {e}"));
        well_formed(&script, &w.module, &ProfileLimits::default());
    }
    // Fault is a disjunction: refuting it is a case analysis.
    let claim = prover
        .claim(&Statement::ElementNecessary {
            statute: w.reference(0),
            precondition: 0,
        })
        .expect("claim");
    let script = prover
        .prove(&claim, &w.case(&without("intent")), &ProofOptions::new())
        .expect("script");
    assert!(script.text().contains("Or.elim"), "{}", script.text());
    assert!(
        script
            .text()
            .contains("Legalis.Core.ne_true_of_eq_false (Nat.beq 0 1) (Eq.refl false)"),
        "{}",
        script.text()
    );
}

#[test]
fn a_case_that_does_not_show_the_claim_gets_no_script() {
    let w = world(vec![benefit("benefit", 18), benefit("benefit-v2", 20)]);
    let prover = w.prover();
    let claims = benefit_claims(&w);
    for (i, (statement, _)) in claims.iter().enumerate() {
        let claim = prover.claim(statement).expect("claim");
        for (j, (_, case)) in claims.iter().enumerate() {
            let result = prover.prove(&claim, case, &ProofOptions::new());
            // Statements: can apply, can fail, age necessary, residence
            // necessary, exception defeats, amendment differs. Cases: an
            // adult, a child (twice), a non-resident, a high income, and
            // nineteen years (between the two versions).
            const SHOWN: [[bool; 6]; 6] = [
                [true, false, false, false, false, true],
                [false, true, true, true, true, false],
                [false, true, true, false, false, false],
                [false, false, false, true, false, false],
                [false, false, false, false, true, false],
                [false, false, false, false, false, true],
            ];
            let shown = SHOWN[i][j];
            match result {
                Ok(script) => {
                    assert!(shown, "{statement:?} with case {j} should be refused");
                    well_formed(&script, &w.module, &ProfileLimits::default());
                }
                Err(ProofError::NotShown { detail }) => {
                    assert!(!shown, "{statement:?} with case {j}: {detail}");
                }
                Err(e) => panic!("{statement:?} with case {j}: {e}"),
            }
        }
    }
}

#[test]
fn a_number_outside_the_range_of_its_fact_is_no_witness() {
    let w = world(vec![benefit("benefit", 18)]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    let mut case = w.case(&[("age", "30"), ("income", "1000"), ("resident", "yes")]);
    let age = w.spec.schema().find(&Origin::Age).expect("age");
    // No one is 2^32 years old: the definitions alone would accept it.
    assert!(case.set(age, Value::Int(Int::new(1 << 32))));
    match prover.prove(&claim, &case, &ProofOptions::new()) {
        Err(ProofError::NotShown { detail }) => {
            assert!(detail.contains("Nat.blt 4294967295 4294967296"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
    // Below the least value there is no numeral at all.
    assert!(case.set(age, Value::Int(Int::new(-1))));
    assert!(matches!(
        prover.prove(&claim, &case, &ProofOptions::new()),
        Err(ProofError::Lean(_))
    ));
    // A value of the wrong sort.
    assert!(case.set(age, Value::Bool(true)));
    assert!(matches!(
        prover.prove(&claim, &case, &ProofOptions::new()),
        Err(ProofError::Lean(_))
    ));
}

#[test]
fn a_case_that_violates_a_domain_formula_is_no_witness() {
    let w = world(vec![benefit("benefit", 18)]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanFailToApply {
            statute: w.reference(0),
        })
        .expect("claim");
    let mut case = w.case(&[("age", "12"), ("resident", "yes")]);
    assert!(prover.prove(&claim, &case, &ProofOptions::new()).is_ok());
    // "Income unknown" and "income 7" together describe no case.
    let income = w.spec.schema().find(&Origin::Income).expect("income");
    assert!(case.set(income, Value::Int(Int::new(7))));
    match prover.prove(&claim, &case, &ProofOptions::new()) {
        Err(ProofError::NotShown { detail }) => assert!(detail.contains("domain"), "{detail}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unchecked_script_follows_the_belief_and_states_the_case() {
    let w = world(vec![benefit("benefit", 18)]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    let adult = w.case(&[("age", "30"), ("income", "1000"), ("resident", "yes")]);
    let child = w.case(&[("age", "12"), ("income", "1000"), ("resident", "yes")]);
    let honest = prover
        .prove(&claim, &adult, &ProofOptions::new())
        .expect("script");
    let same = prover
        .prove_unchecked(&claim, &adult, &adult, &ProofOptions::new())
        .expect("script");
    assert_eq!(honest, same);
    // The statement is the child's; the term is the one for an adult.
    let wrong = prover
        .prove_unchecked(&claim, &child, &adult, &ProofOptions::new())
        .expect("a script is written; it is the kernel that must refuse it");
    assert_eq!(
        wrong.instance().expect("instance").statement(),
        claim.instance_statement(&child).expect("instance")
    );
    assert_eq!(
        wrong.instance().expect("instance").proof(),
        honest.instance().expect("instance").proof()
    );
    well_formed(&wrong, &w.module, &ProfileLimits::default());
    // A belief that does not show the claim either: nothing to write.
    assert!(matches!(
        prover.prove_unchecked(&claim, &adult, &child, &ProofOptions::new()),
        Err(ProofError::NotShown { .. })
    ));
}

// ---------------------------------------------------------------------
// Claims about every case.

#[test]
fn a_claim_about_every_case_is_proved_by_identity_or_not_at_all() {
    let dead = Statute::new("dead", "Dead", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
        .with_precondition(Condition::Not(Box::new(Condition::age(
            ComparisonOp::GreaterOrEqual,
            18,
        ))));
    let w = world(vec![
        benefit("benefit", 18),
        benefit("twin", 18),
        benefit("benefit-v2", 20),
        dead,
    ]);
    let prover = w.prover();
    let options = ProofOptions::new();
    let equivalent = |a: usize, b: usize| Statement::Equivalent {
        first: w.reference(a),
        second: w.reference(b),
    };

    let claim = prover.claim(&equivalent(0, 1)).expect("claim");
    let script = prover.prove_every_case(&claim, &options).expect("script");
    well_formed(&script, &w.module, &ProfileLimits::default());
    let theorem = script.universal().expect("a universal theorem");
    assert_eq!(theorem.statement(), claim.closed_statement());
    assert_eq!(
        theorem.proof(),
        "fun x0_age_known x1_age x2_attr_present_resident x3_income_known x4_income => \
         ⟨⟨fun h1 => h1, fun h2 => h2⟩, ⟨fun h1 => h1, fun h2 => h2⟩⟩"
    );
    assert_eq!(script.closing(), &Closing::Universal);
    assert!(script.instance().is_none() && script.existential().is_none());
    assert_eq!(script.len(), 1);

    // 18 and 20 are different readings: nothing is established here.
    let claim = prover.claim(&equivalent(0, 2)).expect("claim");
    match prover.prove_every_case(&claim, &options) {
        Err(ProofError::NotEstablished { detail }) => {
            assert!(detail.contains("s_benefit_u2d_v2"), "{detail}");
        }
        other => panic!("{other:?}"),
    }

    // "At least 18" and "not at least 18" together: the reading is False.
    let claim = prover
        .claim(&Statement::Dead {
            statute: w.reference(3),
        })
        .expect("claim");
    let script = prover.prove_every_case(&claim, &options).expect("script");
    well_formed(&script, &w.module, &ProfileLimits::default());
    let theorem = script.universal().expect("a universal theorem");
    assert!(
        theorem.statement().ends_with("→ False"),
        "{}",
        theorem.statement()
    );
    assert!(
        theorem.proof().ends_with(" h1 => h1"),
        "{}",
        theorem.proof()
    );

    let claim = prover
        .claim(&Statement::Dead {
            statute: w.reference(0),
        })
        .expect("claim");
    assert!(matches!(
        prover.prove_every_case(&claim, &options),
        Err(ProofError::NotEstablished { .. })
    ));

    // Each route takes its own kind of claim.
    let case = w.case(&[("age", "30")]);
    assert!(matches!(
        prover.prove(&claim, &case, &options),
        Err(ProofError::WrongRoute { .. })
    ));
    assert!(matches!(
        claim.instance_statement(&case),
        Err(ProofError::WrongRoute { .. })
    ));
    let some = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    assert!(matches!(
        prover.prove_every_case(&some, &options),
        Err(ProofError::WrongRoute { .. })
    ));
}

#[test]
fn two_formulations_with_one_normal_form_are_equivalent_by_identity() {
    // The elements in the other order, one under a double negation.
    let resident = Condition::has_attribute("resident");
    let rewritten = Statute::new(
        "rewritten",
        "Benefit",
        Effect::new(EffectType::Grant, "benefit"),
    )
    .with_precondition(Condition::Not(Box::new(Condition::Not(Box::new(resident)))))
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    .with_exception(StatuteException::new(
        "high-income",
        "income above 5,000,000",
        Condition::income(ComparisonOp::GreaterThan, 5_000_000),
    ));
    // One conjunction instead of two elements: the evaluator reads it in
    // order, and the reading is another formula.
    let joined = Statute::new(
        "joined",
        "Benefit",
        Effect::new(EffectType::Grant, "benefit"),
    )
    .with_precondition(Condition::And(
        Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        Box::new(Condition::has_attribute("resident")),
    ))
    .with_exception(StatuteException::new(
        "high-income",
        "income above 5,000,000",
        Condition::income(ComparisonOp::GreaterThan, 5_000_000),
    ));
    let w = world(vec![benefit("benefit", 18), rewritten, joined]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::Equivalent {
            first: w.reference(0),
            second: w.reference(1),
        })
        .expect("claim");
    let script = prover
        .prove_every_case(&claim, &ProofOptions::new())
        .expect("the same normal form");
    well_formed(&script, &w.module, &ProfileLimits::default());
    assert_eq!(
        script.universal().map(|t| t.statement()),
        Some(claim.closed_statement())
    );
    let claim = prover
        .claim(&Statement::Equivalent {
            first: w.reference(0),
            second: w.reference(2),
        })
        .expect("claim");
    // Not proved here and not refuted: a question for the solver.
    assert!(matches!(
        prover.prove_every_case(&claim, &ProofOptions::new()),
        Err(ProofError::NotEstablished { .. })
    ));
}

// ---------------------------------------------------------------------
// Propositions: every connective, both ways.

#[test]
fn propositions_with_every_connective_have_scripts() {
    use Part::{Applicability, Exception, InForce, Precondition};
    let w = world(vec![benefit("benefit", 18), nested()]);
    let prover = w.prover();
    let holds = Proposition::holds;
    let fails = Proposition::fails;
    let case = w.case(&[
        ("age", "30"),
        ("income", "50"),
        ("resident", "yes"),
        ("p1", "x"),
        ("p2", "x"),
        ("p4", "x"),
        ("p6", "x"),
    ]);
    // True implications and bi-implications of each kind, a refuted
    // implication, a refuted bi-implication in both directions, a negated
    // conjunction and a negated disjunction.
    let parts = vec![
        holds(0, Applicability)
            .implies(holds(1, InForce))
            .expect("p"),
        fails(0, Applicability)
            .implies(holds(0, Exception(0)))
            .expect("p"),
        holds(0, Applicability)
            .iff(holds(1, Applicability))
            .expect("p"),
        fails(0, Applicability)
            .iff(fails(1, Precondition(1)))
            .expect("p"),
        holds(0, Applicability)
            .implies(fails(0, Applicability))
            .expect("p")
            .negated()
            .expect("p"),
        holds(0, Applicability)
            .iff(fails(1, Applicability))
            .expect("p")
            .negated()
            .expect("p"),
        fails(0, Precondition(0))
            .iff(holds(1, Precondition(0)))
            .expect("p")
            .negated()
            .expect("p"),
        Proposition::all(vec![holds(0, Applicability), fails(1, Applicability)])
            .expect("p")
            .negated()
            .expect("p"),
        Proposition::any(vec![fails(0, Applicability), fails(1, Applicability)])
            .expect("p")
            .negated()
            .expect("p"),
        Proposition::any(vec![fails(0, Applicability), holds(1, Applicability)]).expect("p"),
        // A negation under a negation, an implication under an implication.
        holds(0, Applicability)
            .negated()
            .expect("p")
            .negated()
            .expect("p"),
        holds(0, Applicability)
            .implies(
                fails(0, Applicability)
                    .implies(fails(1, InForce))
                    .expect("p"),
            )
            .expect("p"),
        holds(0, Applicability)
            .implies(
                Proposition::all(vec![holds(1, Applicability), fails(1, Applicability)])
                    .expect("p"),
            )
            .expect("p")
            .negated()
            .expect("p"),
    ];
    let proposition = Proposition::all(parts.clone()).expect("p");
    let claim = prover.claim_some_case(&proposition).expect("claim");
    assert!(claim.statement().is_none());
    let script = prover
        .prove(&claim, &case, &ProofOptions::new())
        .expect("script");
    well_formed(&script, &w.module, &ProfileLimits::default());
    assert_eq!(script.closing(), &Closing::Stated);
    // The negation of each part is false on the case: no script.
    for part in parts {
        let claim = prover
            .claim_some_case(&part.negated().expect("p"))
            .expect("claim");
        assert!(matches!(
            prover.prove(&claim, &case, &ProofOptions::new()),
            Err(ProofError::NotShown { .. })
        ));
    }
}

#[test]
fn a_proposition_has_a_size_limit() {
    let mut p = Proposition::holds(0, Part::Applicability);
    let mut refused = false;
    for _ in 0..MAX_PROPOSITION_NODES + 2 {
        match p.clone().negated() {
            Ok(next) => p = next,
            Err(ProofError::LimitExceeded { limit, .. }) => {
                assert_eq!(limit, MAX_PROPOSITION_NODES as u64);
                refused = true;
                break;
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert!(refused);
    assert!(p.len() <= MAX_PROPOSITION_NODES && !p.is_empty());
    let wide: Vec<Proposition> = (0..600)
        .map(|_| {
            Proposition::holds(0, Part::Applicability)
                .negated()
                .expect("p")
        })
        .collect();
    assert!(matches!(
        Proposition::all(wide),
        Err(ProofError::LimitExceeded { .. })
    ));
    assert!(matches!(
        Proposition::any(Vec::new()),
        Err(ProofError::CannotCertify { .. })
    ));
    let one = Proposition::all(vec![Proposition::fails(0, Part::InForce)]).expect("p");
    assert_eq!(one, Proposition::fails(0, Part::InForce));
}

// ---------------------------------------------------------------------
// Options, limits, splitting.

#[test]
fn labels_keep_scripts_apart() {
    assert!(matches!(
        ProofOptions::new().with_label(""),
        Err(ProofError::InvalidLabel { .. })
    ));
    assert!(matches!(
        ProofOptions::new().with_label("a.b"),
        Err(ProofError::InvalidLabel { .. })
    ));
    assert!(matches!(
        ProofOptions::new().with_label(&"x".repeat(65)),
        Err(ProofError::InvalidLabel { .. })
    ));
    let w = world(vec![benefit("benefit", 18)]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    let case = w.case(&[("age", "30"), ("income", "1000"), ("resident", "yes")]);
    let one = prover
        .prove(
            &claim,
            &case,
            &ProofOptions::new().with_label("a1").expect("label"),
        )
        .expect("script");
    let two = prover
        .prove(
            &claim,
            &case,
            &ProofOptions::new().with_label("b_2").expect("label"),
        )
        .expect("script");
    for t in one.theorems() {
        assert!(t.name().starts_with("t_a1"), "{}", t.name());
        assert!(two.theorems().all(|u| u.name() != t.name()));
    }
    assert_eq!(
        one.instance().map(|t| t.qualified_name()),
        Some("Legalis.Spec.t_a1")
    );
    let both = format!("{}{}", one.text(), two.text());
    screen(&w.module.with_theorems(&both), &ProfileLimits::default()).expect("in the profile");
}

#[test]
fn the_existential_theorem_is_left_out_past_the_bound() {
    let w = world(vec![benefit("benefit", 18)]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    let case = w.case(&[("age", "30"), ("income", "1000"), ("resident", "yes")]);
    let script = prover
        .prove(
            &claim,
            &case,
            &ProofOptions::new().with_existential_binders(4),
        )
        .expect("script");
    assert_eq!(
        script.closing(),
        &Closing::Omitted {
            binders: 5,
            limit: 4
        }
    );
    assert!(script.existential().is_none());
    assert_eq!(script.conclusion().role(), Role::Instance);
    // Too small a budget for `∃` over five facts, enough for the rest.
    let tight = ProofOptions::new().with_limits(ProfileLimits::default().with_operators(20));
    let script = prover.prove(&claim, &case, &tight).expect("script");
    assert_eq!(script.closing(), &Closing::TooLarge);
    well_formed(&script, &w.module, &tight.limits());
}

#[test]
fn a_statute_without_facts_needs_no_existential_theorem() {
    let w = world(vec![Statute::new(
        "always",
        "Always",
        Effect::new(EffectType::Grant, "x"),
    )]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    assert_eq!(
        claim.closed_statement(),
        "(Legalis.Spec.s_always.domain ∧ Legalis.Spec.s_always.applies)"
    );
    let script = prover
        .prove(&claim, &w.case(&[]), &ProofOptions::new())
        .expect("script");
    assert_eq!(script.closing(), &Closing::NotNeeded);
    assert_eq!(
        script.instance().map(|t| t.statement()),
        Some(claim.closed_statement())
    );
    well_formed(&script, &w.module, &ProfileLimits::default());
    // It never fails to apply: no case shows that it can.
    let claim = prover
        .claim(&Statement::CanFailToApply {
            statute: w.reference(0),
        })
        .expect("claim");
    assert!(matches!(
        prover.prove(&claim, &w.case(&[]), &ProofOptions::new()),
        Err(ProofError::NotShown { .. })
    ));
}

#[test]
fn small_limits_split_the_obligation_or_give_a_typed_error() {
    let w = world(vec![nested()]);
    let prover = w.prover();
    let cases = [
        w.case(&[
            ("age", "30"),
            ("income", "50"),
            ("p1", "x"),
            ("p2", "x"),
            ("p4", "x"),
            ("p6", "x"),
        ]),
        w.case(&[("age", "30"), ("income", "500"), ("p5", "x"), ("p6", "x")]),
        w.case(&[("age", "12"), ("income", "50")]),
        w.case(&[("p0", "x"), ("p2", "x"), ("p4", "x")]),
    ];
    let statements = [
        Statement::CanApply {
            statute: w.reference(0),
        },
        Statement::CanFailToApply {
            statute: w.reference(0),
        },
        Statement::ElementNecessary {
            statute: w.reference(0),
            precondition: 0,
        },
        Statement::ElementNecessary {
            statute: w.reference(0),
            precondition: 1,
        },
    ];
    let whole = ProofOptions::new();
    let (mut written, mut split, mut refused) = (0, 0, 0);
    for statement in &statements {
        let claim = prover.claim(statement).expect("claim");
        for case in &cases {
            let reference = prover.prove(&claim, case, &whole);
            for operators in [4usize, 8, 12, 16, 20, 24, 28, 32, 40, 48, 64, 96] {
                for nesting in [3usize, 4, 6, 256] {
                    let limits = ProfileLimits::default()
                        .with_operators(operators)
                        .with_nesting(nesting);
                    let options = ProofOptions::new().with_limits(limits);
                    match prover.prove(&claim, case, &options) {
                        Ok(script) => {
                            assert!(reference.is_ok());
                            well_formed(&script, &w.module, &limits);
                            written += 1;
                            if script.is_split() {
                                split += 1;
                                let lemmas = reference.as_ref().map(ProofScript::len).unwrap_or(0);
                                assert!(script.len() >= lemmas, "{}", script.text());
                            }
                        }
                        Err(ProofError::LimitExceeded {
                            theorem,
                            found,
                            limit,
                            ..
                        }) => {
                            assert!(reference.is_ok());
                            assert!(theorem.starts_with("Legalis.Spec.t_claim"), "{theorem}");
                            assert!(found > limit);
                            refused += 1;
                        }
                        Err(ProofError::NotShown { .. }) => assert!(reference.is_err()),
                        Err(e) => panic!("{statement:?}: {e}"),
                    }
                }
            }
        }
    }
    // All three happen: whole scripts, split scripts, typed refusals.
    assert!(
        written > split && split > 0 && refused > 0,
        "{written} {split} {refused}"
    );
}

#[test]
fn a_wide_statute_is_split_into_lemmas_under_smaller_limits() {
    // Forty alternatives, as a balanced tree (conditions have a nesting
    // limit of their own): past the default limits, within the ceilings.
    const WIDTH: usize = 40;
    let mut level: Vec<Condition> = (0..WIDTH)
        .map(|i| Condition::has_attribute(format!("k{i:02}")))
        .collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut items = level.into_iter();
        while let Some(a) = items.next() {
            next.push(match items.next() {
                Some(b) => Condition::Or(Box::new(a), Box::new(b)),
                None => a,
            });
        }
        level = next;
    }
    let c = level.pop().expect("one condition");
    let statutes = vec![
        Statute::new("wide", "Wide", Effect::new(EffectType::Grant, "x")).with_precondition(c),
    ];
    let lowered = lower(&statutes).expect("lowers");
    let spec = lowered.into_spec();
    let roomy = ProfileLimits::default()
        .with_operators(4096)
        .with_nesting(1024);
    let module = emit(&spec, &LeanOptions::new().with_limits(roomy)).expect("emits");
    let prover = Prover::new(&spec, &module).expect("prover");
    let reference = StatuteRef::of(&statutes[0]).expect("digest");
    let case = |keys: &[usize]| {
        let attributes: HashMap<String, String> = keys
            .iter()
            .map(|i| (format!("k{i:02}"), "x".to_string()))
            .collect();
        from_context(&spec, &AttributeBasedContext::new(attributes)).expect("case")
    };
    let applies = prover
        .claim(&Statement::CanApply {
            statute: reference.clone(),
        })
        .expect("claim");
    let fails = prover
        .claim(&Statement::CanFailToApply { statute: reference })
        .expect("claim");
    let mut split = 0;
    for (claim, case) in [
        (&applies, case(&[WIDTH - 1])),
        (&applies, case(&[0, 17])),
        (&fails, case(&[])),
    ] {
        let script = prover
            .prove(claim, &case, &ProofOptions::new().with_limits(roomy))
            .expect("script");
        // Forty facts: the instance theorem stands for the claim.
        assert_eq!(
            script.closing(),
            &Closing::Omitted {
                binders: WIDTH,
                limit: 24
            }
        );
        assert!(!script.is_split());
        well_formed(&script, &module, &roomy);
        let largest = script
            .theorems()
            .map(|t| t.measure().ops)
            .max()
            .unwrap_or_default();
        for operators in [largest as usize - 1, 512, 256, 128, 64, 32, 16, 8] {
            if operators as u64 >= largest {
                continue;
            }
            for nesting in [1024usize, 16, 6] {
                let limits = ProfileLimits::default()
                    .with_operators(operators)
                    .with_nesting(nesting);
                match prover.prove(claim, &case, &ProofOptions::new().with_limits(limits)) {
                    Ok(smaller) => {
                        // It did not fit whole: it was split.
                        assert!(smaller.is_split());
                        assert!(smaller.len() > script.len());
                        well_formed(&smaller, &module, &limits);
                        split += 1;
                    }
                    Err(ProofError::LimitExceeded { found, limit, .. }) => assert!(found > limit),
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }
    assert!(split > 0);
}

#[test]
fn a_deep_proposition_gives_a_script_or_a_typed_error_and_no_overflow() {
    let w = world(vec![benefit("benefit", 18)]);
    let prover = w.prover();
    let case = w.case(&[("age", "30"), ("income", "1000"), ("resident", "yes")]);
    let mut written = 0;
    for (depth, first) in [(400usize, true), (401, false), (1000, true), (1023, false)] {
        // An even number of negations over a true proposition, an odd
        // number over a false one.
        let mut p = if first {
            Proposition::holds(0, Part::Applicability)
        } else {
            Proposition::fails(0, Part::Applicability)
        };
        for _ in 0..depth {
            p = p.negated().expect("within the limit of a proposition");
        }
        let claim = prover.claim_some_case(&p).expect("claim");
        // The default nesting is 256: the statement alone passes it.
        assert!(matches!(
            prover.prove(&claim, &case, &ProofOptions::new()),
            Err(ProofError::LimitExceeded { .. })
        ));
        let roomy = ProfileLimits::default()
            .with_operators(4096)
            .with_nesting(1024);
        match prover.prove(&claim, &case, &ProofOptions::new().with_limits(roomy)) {
            Ok(script) => {
                assert!(depth < 1023, "a nesting of {depth} is past every limit");
                well_formed(&script, &w.module, &roomy);
                written += 1;
            }
            Err(ProofError::LimitExceeded { found, limit, .. }) => {
                assert!(found > limit);
                assert_eq!(depth, 1023);
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(written, 3);
}

#[test]
fn the_measure_counts_what_the_screen_counts() {
    for text in [
        "True.intro",
        "⟨Eq.refl true, fun h1 => h1.2.1 True.intro, Or.inr (Or.inl h2)⟩",
        "fun h3 => Or.elim h3.2 (fun h4 => False.elim h4) Legalis.Spec.t_claim_l12",
        "∃ x0_a : Prop, ∃ x1_age : Nat, ((Nat.blt 17 x1_age = true) ∧ (¬ x0_a) ∧ (x0_a ↔ x0_a))",
        "∀ (a : Prop) (b : Nat), (Legalis.Spec.s_a.applies a b) → False",
    ] {
        let report = screen(text, &ProfileLimits::default()).expect("in the profile");
        let measure = Measure::of(text);
        assert_eq!(measure.ops, report.max_operators as u64, "{text}");
        assert_eq!(measure.depth, report.max_nesting as u64, "{text}");
    }
}

#[test]
fn an_abstraction_is_reported_with_the_claim() {
    let statute = Statute::new("judged", "Judged", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::Custom {
            description: "good cause".to_string(),
        });
    let w = world(vec![statute]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    assert_eq!(claim.abstractions().len(), 1);
    assert_eq!(claim.abstractions()[0], w.spec.abstractions()[0].id());
    // The two free propositions of the abstraction, set by hand: the
    // script is written, and it says what it holds modulo.
    let values: Vec<Value> = w
        .spec
        .schema()
        .facts()
        .iter()
        .map(|_| Value::Bool(true))
        .collect();
    let script = prover
        .prove(&claim, &Assignment::new(values), &ProofOptions::new())
        .expect("script");
    assert_eq!(script.abstractions(), claim.abstractions());
    well_formed(&script, &w.module, &ProfileLimits::default());
}

/// Gatekeeper finding: following the documented recipe for the statute
/// `a + b == 0.3`, `abstractions()` is empty, the kernel accepts "never
/// applies" by identity, and the evaluator applies it at a = 0.1, b = 0.2:
/// the claim holds only under the assumption that the attributes of a sum
/// are integers. `Claim::modulo` names abstractions and assumptions
/// together, so a caller cannot miss the assumption.
#[test]
fn a_claim_with_an_assumption_says_it_holds_only_under_it() {
    let sum = Statute::new("sum", "Sum", Effect::new(EffectType::Grant, "g")).with_precondition(
        Condition::Threshold {
            attributes: vec![("a".to_string(), 1.0), ("b".to_string(), 1.0)],
            operator: ComparisonOp::Equal,
            value: 0.3,
        },
    );
    let w = world(vec![sum.clone()]);
    let prover = w.prover();
    let claim = prover
        .claim(&Statement::Dead {
            statute: w.reference(0),
        })
        .expect("claim");
    assert!(claim.abstractions().is_empty());
    assert!(!claim.assumptions().is_empty());
    assert_eq!(claim.modulo(), claim.assumptions());
    assert!(claim.holds_only_modulo());
    // The evaluator applies the statute where the assumption fails.
    let real = AttributeBasedContext::new(HashMap::from([
        ("a".to_string(), "0.1".to_string()),
        ("b".to_string(), "0.2".to_string()),
    ]));
    assert_eq!(
        crate::applicability::assess(&sum, &real),
        crate::applicability::Applicability::Applies
    );
    // A claim without either says so too.
    let w = world(vec![benefit("benefit", 18)]);
    let claim = w
        .prover()
        .claim(&Statement::CanApply {
            statute: w.reference(0),
        })
        .expect("claim");
    assert!(claim.modulo().is_empty());
    assert!(!claim.holds_only_modulo());
}
