//! Raising, normal forms, identities and certificates of
//! `legalis_core::formal`.

mod formal_common;

use formal_common::{case, statute};
use legalis_core::applicability::{Applicability, assess};
use legalis_core::formal::{
    self, Certificate, DiagnosticKind, Evidence, FormalError, Formula, Statement, StatuteRef,
    Trust, Truth, Value, Verdict,
};
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException,
    TemporalValidity,
};
use proptest::prelude::*;
use std::collections::{BTreeMap, HashMap};

fn fail(e: FormalError) -> TestCaseError {
    TestCaseError::fail(e.to_string())
}

/// What a schema says about its facts: names, symbol tables and cuts.
fn facts_of(spec: &formal::FormalSpec) -> Vec<(String, Vec<String>, Vec<formal::Real>)> {
    spec.schema()
        .facts()
        .iter()
        .map(|f| {
            (
                f.name().to_string(),
                f.symbols().to_vec(),
                f.cuts().to_vec(),
            )
        })
        .collect()
}

fn kind(a: &Applicability) -> Option<bool> {
    match a {
        Applicability::Applies => Some(true),
        Applicability::DoesNotApply(_) => Some(false),
        Applicability::Undetermined(_) => None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, failure_persistence: None, ..ProptestConfig::default() })]

    /// Raising inverts lowering: the raised statutes lower to the same
    /// readings and evaluate as the originals on every case in the domain.
    #[test]
    fn raising_a_lowered_statute_gives_the_same_reading_and_the_same_answers(
        statutes in proptest::collection::vec(statute(), 1..3),
        cases in proptest::collection::vec(case(), 1..4),
    ) {
        let lowered = formal::lower(&statutes).map_err(fail)?;
        let spec = lowered.spec();
        let raised = formal::raise(spec).map_err(fail)?;
        let left_out: Vec<&str> = raised
            .diagnostics()
            .iter()
            .filter(|d| d.kind() == DiagnosticKind::NotRaisable)
            .map(|d| d.statute())
            .collect();
        prop_assert_eq!(raised.statutes().len() + left_out.len(), statutes.len());
        let again = formal::lower(raised.statutes()).map_err(fail)?;
        let (old, new) = (spec.digests().map_err(fail)?, again.spec().digests().map_err(fail)?);
        let mut position = 0;
        for (i, original) in statutes.iter().enumerate() {
            if left_out.contains(&original.id.as_str()) {
                continue;
            }
            let back = &raised.statutes()[position];
            let relowered = &again.spec().statutes()[position];
            position += 1;
            prop_assert_eq!(&back.id, &original.id);
            prop_assert_eq!(
                new.reading(relowered.applicability()),
                old.reading(spec.statutes()[i].applicability())
            );
            prop_assert_eq!(new.statute(position - 1), old.statute(i));
            prop_assert_eq!(relowered.effect(), spec.statutes()[i].effect());
            prop_assert_eq!(relowered.meta(), spec.statutes()[i].meta());
            prop_assert_eq!(relowered.standing().rank(), spec.statutes()[i].standing().rank());
            for attributes in &cases {
                let ctx = AttributeBasedContext::new(attributes.clone());
                if formal::from_context(spec, &ctx).is_err() {
                    continue;
                }
                prop_assert_eq!(kind(&assess(back, &ctx)), kind(&assess(original, &ctx)));
            }
        }
        if left_out.is_empty() {
            // The whole specification comes back, up to the source digests
            // (the canonical conditions are not the original text).
            let (n1, n2) = (
                again.spec().normalized().map_err(fail)?,
                spec.normalized().map_err(fail)?,
            );
            prop_assert_eq!(facts_of(&n1), facts_of(&n2));
            prop_assert_eq!(n1.formulas(), n2.formulas());
            prop_assert_eq!(n1.readings(), n2.readings());
            prop_assert_eq!(n1.domain(), n2.domain());
            prop_assert_eq!(n1.abstractions(), n2.abstractions());
            prop_assert_eq!(n1.assumptions(), n2.assumptions());
        }
    }

    /// Normal forms keep the meaning; hashes and the canonical ordering do
    /// not depend on the order in which statutes were given.
    #[test]
    fn normal_forms_keep_the_meaning(
        statutes in proptest::collection::vec(statute(), 1..4),
        attributes in case(),
    ) {
        let spec = formal::lower(&statutes).map_err(fail)?.into_spec();
        spec.validate().map_err(fail)?;
        let ctx = AttributeBasedContext::new(attributes);
        let Ok(assignment) = formal::from_context(&spec, &ctx) else { return Ok(()); };
        let ev = formal::eval(&spec, &assignment).map_err(fail)?;

        // Negation normal form and substitution, on a private copy of the pool.
        let mut pool = spec.formulas().clone();
        for s in spec.statutes() {
            for f in [s.applies(), s.does_not_apply()] {
                let n = pool.nnf(f).map_err(fail)?;
                prop_assert_eq!(pool.nnf(n).map_err(fail)?, n, "nnf is idempotent");
                prop_assert!(nnf_has_no_negated_connective(&pool, n));
                let values = pool.evaluate(&assignment).map_err(fail)?;
                prop_assert_eq!(values[n.index()], values[f.index()]);
                prop_assert!(pool.size(n).map_err(fail)? as u64 <= pool.tree_size(n).map_err(fail)?);
                // Everything substituted: a constant, the value itself.
                let facts = pool.facts_of(&[f]).map_err(fail)?;
                let all: BTreeMap<_, Value> = facts
                    .iter()
                    .filter_map(|id| assignment.get(*id).map(|v| (*id, v)))
                    .collect();
                let constant = pool.substitute(f, &all).map_err(fail)?;
                prop_assert_eq!(
                    pool.node(constant),
                    Some(if values[f.index()] { &Formula::True } else { &Formula::False })
                );
                // Half substituted: the rest still evaluates to the value.
                let half: BTreeMap<_, Value> = all.iter().step_by(2).map(|(k, v)| (*k, *v)).collect();
                let rest = pool.substitute(f, &half).map_err(fail)?;
                let again = pool.evaluate(&assignment).map_err(fail)?;
                prop_assert_eq!(again[rest.index()], values[f.index()]);
                let left = pool.facts_of(&[rest]).map_err(fail)?;
                prop_assert!(left.iter().all(|k| !half.contains_key(k)));
            }
        }
        // The canonical ordering: same meaning, idempotent, valid.
        let normal = spec.normalized().map_err(fail)?;
        normal.validate().map_err(fail)?;
        prop_assert_eq!(&normal.normalized().map_err(fail)?, &normal);
        let a2 = formal::from_context(&normal, &ctx).map_err(fail)?;
        let ev2 = formal::eval(&normal, &a2).map_err(fail)?;
        prop_assert_eq!(ev2.statutes(), ev.statutes());
        let (dn, ds) = (normal.digests().map_err(fail)?, spec.digests().map_err(fail)?);
        prop_assert_eq!(dn.spec(), ds.spec());

        // Statutes given in the opposite order: same facts, same hashes.
        let reversed: Vec<Statute> = statutes.iter().rev().cloned().collect();
        let other = formal::lower(&reversed).map_err(fail)?.into_spec();
        let (d1, d2) = (spec.digests().map_err(fail)?, other.digests().map_err(fail)?);
        let n = statutes.len();
        for i in 0..n {
            prop_assert_eq!(
                d1.reading(spec.statutes()[i].applicability()),
                d2.reading(other.statutes()[n - 1 - i].applicability())
            );
        }
        let other_normal = other.normalized().map_err(fail)?;
        prop_assert_eq!(other_normal.schema(), normal.schema());
        prop_assert_eq!(other_normal.domain().len(), normal.domain().len());
    }

    /// A specification survives serialization, and a tampered one is caught.
    #[test]
    fn specifications_survive_json(statutes in proptest::collection::vec(statute(), 1..3)) {
        let lowered = formal::lower(&statutes).map_err(fail)?;
        let text = serde_json::to_string(&lowered).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let back: formal::Lowered =
            serde_json::from_str(&text).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(&back, &lowered);
        back.spec().validate().map_err(fail)?;
        let (db, dl) = (
            back.spec().digests().map_err(fail)?,
            lowered.spec().digests().map_err(fail)?,
        );
        prop_assert_eq!(db.spec(), dl.spec());
    }
}

fn nnf_has_no_negated_connective(pool: &formal::FormulaPool, root: formal::FormulaId) -> bool {
    let mut todo = vec![root];
    while let Some(id) = todo.pop() {
        match pool.node(id) {
            Some(Formula::Not(a)) => {
                if matches!(
                    pool.node(*a),
                    Some(Formula::And(_) | Formula::Or(_) | Formula::Not(_))
                ) {
                    return false;
                }
            }
            Some(Formula::And(v) | Formula::Or(v)) => todo.extend(v.iter().copied()),
            _ => {}
        }
    }
    true
}

fn vote() -> Statute {
    Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
        .with_precondition(Condition::attribute_equals("citizen", "yes"))
}

#[test]
fn negation_normal_form_pushes_negations_to_the_atoms() {
    let statute = Statute::new("s", "t", Effect::new(EffectType::Grant, "g")).with_precondition(
        Condition::not(Condition::or(
            Condition::and(
                Condition::age(ComparisonOp::LessThan, 18),
                Condition::has_attribute("a"),
            ),
            Condition::not(Condition::attribute_equals("b", "x")),
        )),
    );
    let spec = formal::lower(&[statute]).expect("total").into_spec();
    let mut pool = spec.formulas().clone();
    for f in [
        spec.statutes()[0].applies(),
        spec.statutes()[0].does_not_apply(),
    ] {
        let n = pool.nnf(f).expect("fits");
        assert!(nnf_has_no_negated_connective(&pool, n));
    }
}

#[test]
fn the_normal_form_is_a_fixed_point_when_renumbering_rewrites_an_atom() {
    // The facts of "r" are declared before those of "r.x", but their names
    // sort the other way round. A sum written r - r.x <= k therefore has a
    // negative first coefficient once the facts are in name order, and is
    // rewritten as a negation - a node of another height.
    let sum = |value: f64| Condition::Threshold {
        attributes: vec![("r".to_string(), 1.0), ("r.x".to_string(), -1.0)],
        operator: ComparisonOp::LessOrEqual,
        value,
    };
    let mut statute = Statute::new("s", "t", Effect::new(EffectType::Grant, "g"));
    for value in [3.0, 4.0, 5.0, 6.0, 7.0, 8.0] {
        statute.preconditions.push(Condition::or(
            sum(value),
            Condition::has_attribute(format!("k{value}")),
        ));
    }
    let spec = formal::lower(&[statute]).expect("total").into_spec();
    let normal = spec.normalized().expect("fits");
    normal.validate().expect("well formed");
    assert_eq!(normal.normalized().expect("fits"), normal);
    for (r, x, expected) in [("4", "1", Truth::True), ("5", "1", Truth::False)] {
        let ctx = AttributeBasedContext::new(HashMap::from([
            ("r".to_string(), r.to_string()),
            ("r.x".to_string(), x.to_string()),
        ]));
        for s in [&spec, &normal] {
            let assignment = formal::from_context(s, &ctx).expect("in the domain");
            let ev = formal::eval(s, &assignment).expect("complete");
            assert_eq!(ev.statutes(), &[expected]);
        }
    }
}

#[test]
fn typical_statutes_are_raised_without_any_diagnostic() {
    use ComparisonOp::*;
    let date = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d);
    let mut pension = Statute::new(
        "pension",
        "Pension",
        Effect::new(EffectType::Grant, "pension"),
    )
    .with_precondition(Condition::or(
        Condition::age(GreaterOrEqual, 65),
        Condition::and(
            Condition::age(GreaterOrEqual, 60),
            Condition::Duration {
                operator: GreaterOrEqual,
                value: 40,
                unit: legalis_core::DurationUnit::Years,
            },
        ),
    ))
    .with_precondition(Condition::calculation("income * 0.2", LessThan, 5000.0))
    .with_precondition(Condition::Threshold {
        attributes: vec![("assets".to_string(), 0.5), ("savings".to_string(), 1.0)],
        operator: LessOrEqual,
        value: 100000.0,
    })
    .with_precondition(Condition::Threshold {
        attributes: vec![("hours".to_string(), 1.0)],
        operator: GreaterThan,
        value: 37.5,
    })
    .with_precondition(Condition::in_set(
        "status",
        vec!["resident".to_string(), "citizen".to_string()],
    ))
    .with_precondition(Condition::Composite {
        conditions: vec![
            (0.6, Box::new(Condition::has_attribute("disabled"))),
            (0.5, Box::new(Condition::income(LessThan, 20000))),
            (
                0.4,
                Box::new(Condition::ResidencyDuration {
                    operator: GreaterOrEqual,
                    months: 120,
                }),
            ),
        ],
        threshold: 0.9,
    })
    .with_precondition(Condition::Fuzzy {
        attribute: "score".to_string(),
        membership_points: vec![(0.0, 0.0), (50.0, 0.5), (100.0, 1.0)],
        min_membership: 0.7,
    })
    .with_precondition(Condition::custom("of good character"));
    pension.exceptions.push(StatuteException {
        id: "abroad".to_string(),
        description: "lives abroad".to_string(),
        condition: Condition::not(Condition::Geographic {
            region_type: legalis_core::RegionType::Country,
            region_id: "JP".to_string(),
        }),
    });
    pension.temporal_validity = TemporalValidity {
        effective_date: date(2020, 4, 1),
        expiry_date: None,
        enacted_at: Some(chrono::DateTime::from_timestamp(1_577_836_800, 0).unwrap_or_default()),
        amended_at: None,
    };
    pension.jurisdiction = Some("JP".to_string());
    pension.version = 3;
    pension.applies_to = vec!["person".to_string()];
    let statutes = vec![pension, vote()];
    let lowered = formal::lower(&statutes).expect("total");
    let raised = formal::raise(lowered.spec()).expect("well formed");
    let not_raised: Vec<_> = raised
        .diagnostics()
        .iter()
        .filter(|d| d.kind() == DiagnosticKind::NotRaisable)
        .collect();
    assert!(not_raised.is_empty(), "{not_raised:?}");
    assert_eq!(raised.statutes().len(), 2);
    let back = &raised.statutes()[0];
    assert_eq!(back.temporal_validity, statutes[0].temporal_validity);
    assert_eq!(back.jurisdiction, statutes[0].jurisdiction);
    assert_eq!(back.version, 3);
    assert_eq!(back.effect, statutes[0].effect);
    assert_eq!(back.exceptions[0].id, "abroad");
    // Lowering the raised statutes gives the same specification up to the
    // source digests and the recorded specificity.
    let again = formal::lower(raised.statutes()).expect("total");
    let (a, b) = (
        lowered.spec().normalized().expect("fits"),
        again.spec().normalized().expect("fits"),
    );
    assert_eq!(a.schema(), b.schema());
    assert_eq!(a.formulas(), b.formulas());
    assert_eq!(a.readings(), b.readings());
    assert_eq!(a.domain(), b.domain());
    assert_eq!(a.abstractions(), b.abstractions());
}

#[test]
fn what_cannot_be_raised_is_reported_and_left_out() {
    // A node beyond the nesting limit: undetermined when reached, and no
    // condition of legal depth says that.
    let mut deep = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    for _ in 0..150 {
        deep = Condition::not(deep);
    }
    let statutes = vec![
        Statute::new("deep", "t", Effect::new(EffectType::Grant, "g")).with_precondition(deep),
        vote(),
    ];
    let lowered = formal::lower(&statutes).expect("total");
    let raised = formal::raise(lowered.spec()).expect("well formed");
    assert_eq!(raised.statutes().len(), 1);
    assert_eq!(raised.statutes()[0].id, "vote");
    assert!(
        raised
            .diagnostics()
            .iter()
            .any(|d| d.kind() == DiagnosticKind::NotRaisable && d.statute() == "deep")
    );
}

#[test]
fn a_tampered_specification_does_not_validate() {
    let lowered = formal::lower(&[vote()]).expect("total");
    let mut json = serde_json::to_value(lowered.spec()).expect("serializes");
    // Swap "applies" and "does not apply" of the statute.
    let s = &mut json["statutes"][0];
    let (a, b) = (s["applies"].clone(), s["does_not_apply"].clone());
    s["applies"] = b;
    s["does_not_apply"] = a;
    let tampered: formal::FormalSpec = serde_json::from_value(json).expect("same shape");
    assert!(matches!(
        tampered.validate(),
        Err(FormalError::Malformed { .. })
    ));
    // A wrong format version is refused as well.
    let mut json = serde_json::to_value(lowered.spec()).expect("serializes");
    json["version"] = serde_json::json!(99);
    let other: formal::FormalSpec = serde_json::from_value(json).expect("same shape");
    assert!(other.validate().is_err());
}

#[test]
fn an_assignment_that_is_no_case_is_refused_by_the_bridge() {
    let lowered = formal::lower(&[vote()]).expect("total");
    let spec = lowered.spec();
    let ctx = AttributeBasedContext::new(HashMap::new());
    let mut assignment = formal::from_context(spec, &ctx).expect("in the domain");
    // "The age is unknown and it is 30" violates a domain formula.
    let age = spec.schema().find(&formal::Origin::Age).expect("declared");
    assert!(assignment.set(age, Value::Int(formal::Int::new(30))));
    let ev = formal::eval(spec, &assignment).expect("fits the schema");
    assert!(!ev.domain_holds());
    assert!(matches!(
        formal::to_context(spec, &assignment),
        Err(FormalError::Unrealizable { .. })
    ));
    // A value outside the bounds of its fact is no assignment at all.
    assert!(assignment.set(age, Value::Int(formal::Int::new(-1))));
    assert!(matches!(
        formal::eval(spec, &assignment),
        Err(FormalError::BadAssignment { .. })
    ));
}

fn witness(statutes: &[Statute], attributes: &[(&str, &str)]) -> formal::CaseContext {
    let lowered = formal::lower(statutes).expect("total");
    let ctx = AttributeBasedContext::new(
        attributes
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    );
    let assignment = formal::from_context(lowered.spec(), &ctx).expect("in the domain");
    formal::to_context(lowered.spec(), &assignment).expect("a case")
}

#[test]
fn only_checked_results_count_as_established() {
    let statute = vote();
    let r = StatuteRef::of(&statute).expect("digest");
    let adult = witness(
        std::slice::from_ref(&statute),
        &[("age", "30"), ("citizen", "yes")],
    );
    let kernel = || Evidence::KernelChecked {
        checker: "oxilean-kernel".to_string(),
        version: "0.1.7".to_string(),
        proof: "00".to_string(),
    };
    let solver = || Evidence::SolverReported {
        solver: "oxiz".to_string(),
        version: "0.2".to_string(),
        core: vec!["age.known".to_string()],
        witnesses: vec![adult.clone()],
    };
    let replayed = || Evidence::Replayed {
        witness: adult.clone(),
    };
    let unknown = || Evidence::Unknown {
        reason: "time limit".to_string(),
    };
    let unsupported = || Evidence::Unsupported {
        reason: "no arithmetic".to_string(),
    };
    let can_apply = Statement::CanApply { statute: r.clone() };
    let dead = Statement::Dead { statute: r.clone() };

    let established = |c: &Certificate| c.is_established();
    // Kernel-checked: yes, whatever the statement, unless it is open or conditional.
    assert!(established(&Certificate::new(
        dead.clone(),
        Verdict::Holds,
        kernel()
    )));
    assert!(established(&Certificate::new(
        can_apply.clone(),
        Verdict::Refuted,
        kernel()
    )));
    assert!(!established(&Certificate::new(
        dead.clone(),
        Verdict::Open,
        kernel()
    )));
    let modulo = Certificate::new(dead.clone(), Verdict::Holds, kernel())
        .with_abstractions(vec!["abc".to_string()]);
    assert_eq!(modulo.trust(), Trust::ModuloAbstractions);
    assert!(!established(&modulo));
    let assumed = Certificate::new(dead.clone(), Verdict::Holds, kernel())
        .with_assumptions(vec!["integers only".to_string()]);
    assert!(!established(&assumed));
    // A replayed case: yes where one case settles the matter, never otherwise.
    assert!(established(&Certificate::new(
        can_apply.clone(),
        Verdict::Holds,
        replayed()
    )));
    assert!(established(&Certificate::new(
        dead.clone(),
        Verdict::Refuted,
        replayed()
    )));
    assert!(!established(&Certificate::new(
        dead.clone(),
        Verdict::Holds,
        replayed()
    )));
    assert!(!established(&Certificate::new(
        can_apply.clone(),
        Verdict::Refuted,
        replayed()
    )));
    assert!(!established(&Certificate::new(
        can_apply.clone(),
        Verdict::Open,
        replayed()
    )));
    // A replayed case needs no abstraction: the evaluator ran the real conditions.
    assert!(established(
        &Certificate::new(can_apply.clone(), Verdict::Holds, replayed())
            .with_abstractions(vec!["abc".to_string()])
    ));
    // Everything else: no.
    for verdict in [Verdict::Holds, Verdict::Refuted, Verdict::Open] {
        for statement in [can_apply.clone(), dead.clone()] {
            for evidence in [solver(), unknown(), unsupported()] {
                let c = Certificate::new(statement.clone(), verdict, evidence);
                assert!(!established(&c), "{:?}", c.trust());
            }
        }
    }
    assert_eq!(
        Certificate::new(dead.clone(), Verdict::Holds, solver()).trust(),
        Trust::SolverReported
    );
    assert_eq!(
        Certificate::new(dead, Verdict::Holds, unknown()).trust(),
        Trust::Unknown
    );
}

#[test]
fn a_witness_is_checked_by_the_evaluator_against_the_bound_statutes() {
    let statute = vote();
    let statutes = vec![statute.clone()];
    let adult = witness(&statutes, &[("age", "30"), ("citizen", "yes")]);
    let minor = witness(&statutes, &[("age", "12"), ("citizen", "yes")]);
    let r = StatuteRef::of(&statute).expect("digest");
    let holds = |statement: Statement, verdict, case: &formal::CaseContext| {
        Certificate::new(
            statement,
            verdict,
            Evidence::Replayed {
                witness: case.clone(),
            },
        )
        .check_witness(&statutes)
        .expect("bound")
    };
    assert!(holds(
        Statement::CanApply { statute: r.clone() },
        Verdict::Holds,
        &adult
    ));
    assert!(!holds(
        Statement::CanApply { statute: r.clone() },
        Verdict::Holds,
        &minor
    ));
    assert!(holds(
        Statement::CanFailToApply { statute: r.clone() },
        Verdict::Holds,
        &minor
    ));
    assert!(holds(
        Statement::Dead { statute: r.clone() },
        Verdict::Refuted,
        &adult
    ));
    assert!(!holds(
        Statement::Dead { statute: r.clone() },
        Verdict::Holds,
        &adult
    ));
    assert!(holds(
        Statement::ElementNecessary {
            statute: r.clone(),
            precondition: 0
        },
        Verdict::Holds,
        &minor
    ));
    assert!(!holds(
        Statement::ElementNecessary {
            statute: r.clone(),
            precondition: 1
        },
        Verdict::Holds,
        &minor
    ));

    // The certificate binds the statute by content: an amended statute is another one.
    let mut amended = statute.clone();
    amended.preconditions[0] = Condition::age(ComparisonOp::GreaterOrEqual, 21);
    let certificate = Certificate::new(
        Statement::CanApply { statute: r.clone() },
        Verdict::Holds,
        Evidence::Replayed {
            witness: adult.clone(),
        },
    );
    assert!(matches!(
        certificate.check_witness(std::slice::from_ref(&amended)),
        Err(FormalError::Binding { .. })
    ));
    // ... and the difference between the two is itself a statement with a witness.
    let twenty = witness(
        &[statute.clone(), amended.clone()],
        &[("age", "20"), ("citizen", "yes")],
    );
    let differs = Certificate::new(
        Statement::AmendmentDiffers {
            before: r.clone(),
            after: StatuteRef::of(&amended).expect("digest"),
        },
        Verdict::Holds,
        Evidence::Replayed { witness: twenty },
    );
    assert!(
        differs
            .check_witness(&[statute.clone(), amended.clone()])
            .expect("bound")
    );
    assert!(differs.is_established());

    // An engine's case becomes evidence only if the evaluator confirms it.
    let can_apply = Statement::CanApply { statute: r.clone() };
    let confirmed =
        Certificate::from_replay(can_apply.clone(), Verdict::Holds, &statutes, adult.clone())
            .expect("bound");
    assert_eq!(confirmed.verdict(), Verdict::Holds);
    assert!(confirmed.is_established());
    let refused =
        Certificate::from_replay(can_apply.clone(), Verdict::Holds, &statutes, minor.clone())
            .expect("bound");
    assert_eq!(refused.verdict(), Verdict::Open);
    assert_eq!(refused.trust(), Trust::Unknown);
    assert!(!refused.is_established());
    // "It can never apply" is not something a case can show.
    let universal = Certificate::from_replay(can_apply, Verdict::Refuted, &statutes, minor.clone())
        .expect("bound");
    assert_eq!(universal.verdict(), Verdict::Open);
    assert!(!universal.is_established());

    // Certificates survive serialization with their label.
    let text = serde_json::to_string(&differs).expect("serializes");
    let back: Certificate = serde_json::from_str(&text).expect("parses");
    assert_eq!(back, differs);
    assert_eq!(back.trust(), Trust::EvaluatorReplayed);
    // A certificate of another format version is not read as one of this.
    let mut json = serde_json::to_value(&differs).expect("serializes");
    json["version"] = serde_json::json!(2);
    let other: Certificate = serde_json::from_value(json).expect("same shape");
    assert_eq!(other.trust(), Trust::Unsupported);
    assert!(!other.is_established());
    assert!(matches!(
        other.check_witness(&[statute.clone(), amended.clone()]),
        Err(FormalError::Binding { .. })
    ));
}

#[test]
fn exceptions_and_opposite_effects_have_witnesses() {
    let mut grant = Statute::new("grant", "Grant", Effect::new(EffectType::Grant, "licence"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    grant.exceptions.push(StatuteException {
        id: "banned".to_string(),
        description: "banned".to_string(),
        condition: Condition::has_attribute("banned"),
    });
    let revoke = Statute::new(
        "revoke",
        "Revoke",
        Effect::new(EffectType::Revoke, "licence"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 80));
    let statutes = vec![grant.clone(), revoke.clone()];
    let (g, r) = (
        StatuteRef::of(&grant).expect("digest"),
        StatuteRef::of(&revoke).expect("digest"),
    );
    let banned = witness(&statutes, &[("age", "30"), ("banned", "1")]);
    let old = witness(&statutes, &[("age", "85")]);
    let check = |statement, case: &formal::CaseContext| {
        Certificate::new(
            statement,
            Verdict::Holds,
            Evidence::Replayed {
                witness: case.clone(),
            },
        )
        .check_witness(&statutes)
        .expect("bound")
    };
    let defeats = Statement::ExceptionDefeats {
        statute: g.clone(),
        exception: "banned".to_string(),
    };
    assert!(check(defeats.clone(), &banned));
    assert!(!check(defeats, &old));
    let overlap = Statement::OppositeEffectsOverlap {
        first: g.clone(),
        second: r.clone(),
    };
    assert!(check(overlap.clone(), &old));
    assert!(!check(overlap, &banned));
    // An element is necessary only where the statute would apply without it.
    let necessary = Statement::ElementNecessary {
        statute: g.clone(),
        precondition: 0,
    };
    let young = witness(&statutes, &[("age", "12")]);
    let young_and_banned = witness(&statutes, &[("age", "12"), ("banned", "1")]);
    assert!(check(necessary.clone(), &young));
    assert!(!check(necessary.clone(), &young_and_banned));
    assert!(!check(necessary, &old));
    let spec = formal::lower(&statutes).expect("total").into_spec();
    assert!(
        spec.statutes()[0]
            .effect()
            .opposes(spec.statutes()[1].effect())
    );
    assert_eq!(
        formal::replay(&statutes, &old),
        vec![Truth::True, Truth::True]
    );
}

#[test]
fn most_generated_statutes_are_raised() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let (mut raised, mut total) = (0usize, 0usize);
    let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..3000 {
        let Ok(tree) = statute().new_tree(&mut runner) else {
            continue;
        };
        let statutes = vec![tree.current()];
        let lowered = formal::lower(&statutes).expect("total");
        let out = formal::raise(lowered.spec()).expect("well formed");
        total += 1;
        raised += out.statutes().len();
        for d in out.diagnostics() {
            if d.kind() == DiagnosticKind::NotRaisable {
                *reasons.entry(d.message().to_string()).or_insert(0) += 1;
            }
        }
    }
    // Raising may refuse, with a diagnostic; it may not give up on
    // ordinary statutes. (All of these are raised at the time of writing.)
    assert!(total >= 2900);
    assert!(
        raised * 100 >= total * 99,
        "{raised} of {total}: {reasons:#?}"
    );
}
