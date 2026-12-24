//! Tests of the formal-methods exporters.
//!
//! - SMT-LIB: the OxiZ solver checks the scripts. For random contexts the
//!   script with that context's facts pinned is satisfiable exactly when
//!   [`assess`] says the statute applies; hand-checked scripts are sat or
//!   unsat as worked out by hand.
//! - Lean 4: the OxiLean elaborator and kernel type-check whole modules.
//!   OxiLean's prelude has no `Nat.le` / `Nat.lt` yet, so the check
//!   declares them first (two axioms with Lean's own types).
//! - Coq, TLA+ and Alloy: compared with hand-checked expected text.

use super::ir::{BoolFact, Cmp, F, IntFact, Lowering, RealFact, Strictness, day_number};
use super::smt::{self, Names, finite_number};
use super::*;
use crate::applicability::{Applicability, assess};
use crate::money::Decimal;
use crate::sim_rng::SimRng;
use crate::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, EvaluationContext, RegionType,
    RelationshipType, StatuteException, TemporalValidity,
};
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet};

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap_or(NaiveDate::MIN)
}

fn age(op: ComparisonOp, v: u32) -> Condition {
    Condition::Age {
        operator: op,
        value: v,
    }
}

fn income(op: ComparisonOp, v: u64) -> Condition {
    Condition::Income {
        operator: op,
        value: v,
    }
}

fn pattern(attr: &str, p: &str, negated: bool) -> Condition {
    Condition::Pattern {
        attribute: attr.into(),
        pattern: p.into(),
        negated,
    }
}

fn attr_eq(k: &str, v: &str) -> Condition {
    Condition::AttributeEquals {
        key: k.into(),
        value: v.into(),
    }
}

fn has(k: &str) -> Condition {
    Condition::HasAttribute { key: k.into() }
}

fn fuzzy_score() -> Condition {
    Condition::Fuzzy {
        attribute: "score".into(),
        membership_points: vec![(10.0, 0.0), (20.0, 1.0)],
        min_membership: 0.5,
    }
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

fn or(a: Condition, b: Condition) -> Condition {
    Condition::Or(Box::new(a), Box::new(b))
}

fn not(a: Condition) -> Condition {
    Condition::Not(Box::new(a))
}

fn statute(id: &str) -> Statute {
    Statute::new(
        id,
        "Test statute",
        Effect::new(EffectType::Grant, "Benefit"),
    )
}

/// Statutes covering every kind of condition the SMT-LIB export encodes
/// exactly, with the given constants for the `Threshold`, `Calculation`
/// and exact-`Threshold` comparisons.
fn statutes_with(threshold: f64, calculation: f64, exactly: f64) -> Vec<Statute> {
    use ComparisonOp::*;
    vec![
        statute("s1-benefit")
            .with_precondition(or(
                and(age(GreaterOrEqual, 18), income(LessThan, 30000)),
                attr_eq("status", "citizen"),
            ))
            .with_exception(StatuteException::new(
                "jp",
                "in Japan",
                Condition::Geographic {
                    region_type: RegionType::Country,
                    region_id: "JP".into(),
                },
            ))
            .with_temporal_validity(
                TemporalValidity::new()
                    .with_effective_date(date(2020, 1, 1))
                    .with_expiry_date(date(2024, 12, 31)),
            ),
        statute("s2-membership")
            .with_precondition(and(
                Condition::SetMembership {
                    attribute: "status".into(),
                    values: vec!["citizen".into(), "resident".into()],
                    negated: false,
                },
                and(
                    pattern("name", "ali", false),
                    not(pattern("name", "mal", false)),
                ),
            ))
            .with_precondition(or(
                Condition::EntityRelationship {
                    relationship_type: RelationshipType::Spouse,
                    target_entity_id: None,
                },
                Condition::EntityRelationship {
                    relationship_type: RelationshipType::Employment,
                    target_entity_id: Some("acme".into()),
                },
            )),
        statute("s3-numeric")
            .with_precondition(Condition::Threshold {
                attributes: vec![("hours".into(), 1.0), ("weight".into(), 10.0)],
                operator: GreaterOrEqual,
                value: threshold,
            })
            .with_precondition(fuzzy_score()),
        statute("s4-facts")
            .with_precondition(Condition::Calculation {
                formula: "income * 0.1".into(),
                operator: GreaterThan,
                value: calculation,
            })
            .with_precondition(Condition::Percentage {
                operator: GreaterOrEqual,
                value: 25,
                context: "ownership".into(),
            })
            .with_precondition(Condition::Duration {
                operator: LessThan,
                value: 5,
                unit: DurationUnit::Years,
            })
            .with_precondition(Condition::ResidencyDuration {
                operator: GreaterOrEqual,
                months: 6,
            }),
        statute("s5-weights")
            .with_precondition(Condition::Composite {
                conditions: vec![
                    (0.5, Box::new(age(GreaterOrEqual, 65))),
                    (0.3, Box::new(has("status"))),
                    (0.4, Box::new(pattern("name", "bob", true))),
                ],
                threshold: 0.7,
            })
            .with_precondition(Condition::Probabilistic {
                condition: Box::new(income(GreaterOrEqual, 50000)),
                probability: 0.8,
                threshold: 0.5,
            })
            .with_precondition(Condition::Temporal {
                base_value: 10.0,
                reference_time: 0,
                rate: 0.0,
                operator: GreaterThan,
                target_value: 5.0,
            })
            .with_precondition(Condition::DateRange {
                start: Some(date(2022, 1, 1)),
                end: None,
            }),
        statute("s6-negations")
            .with_precondition(not(and(fuzzy_score(), age(LessThan, 18))))
            .with_exception(StatuteException::new(
                "fifteen",
                "score of exactly 15",
                Condition::Threshold {
                    attributes: vec![("score".into(), 1.0)],
                    operator: Equal,
                    value: exactly,
                },
            ))
            .with_exception(StatuteException::new(
                "visitor",
                "not a visitor",
                Condition::SetMembership {
                    attribute: "status".into(),
                    values: vec!["visitor".into()],
                    negated: false,
                },
            )),
        statute("s7-undecided-exception")
            .with_precondition(age(GreaterOrEqual, 18))
            .with_precondition(or(attr_eq("score", "15"), has("weight")))
            .with_exception(StatuteException::new(
                "x",
                "name contains x",
                pattern("name", "x", false),
            )),
    ]
}

/// The statutes with constants that need the relative tolerance (checked
/// by evaluating the translation directly).
fn statutes() -> Vec<Statute> {
    statutes_with(40.0, 3000.0, 15.0)
}

/// The statutes with constants the solver handles: OxiZ 0.3.4 computes
/// with 64-bit rationals and overflows on the bound `v / (1 - 1e-15)` that
/// the relative tolerance gives a non-zero constant `v`; around 0 only the
/// absolute tolerance applies.
fn solver_statutes() -> Vec<Statute> {
    statutes_with(0.0, 0.0, 0.0)
}

/// A context in which every fact is independent.
#[derive(Debug, Clone)]
struct TotalCtx {
    age: u32,
    income: u64,
    residency: u32,
    durations: BTreeMap<String, u32>,
    percents: BTreeMap<String, u32>,
    today: NaiveDate,
    timestamp: i64,
    attrs: BTreeMap<String, String>,
    regions: BTreeSet<(String, String)>,
    related: BTreeSet<(String, Option<String>)>,
    formulas: BTreeMap<String, f64>,
}

impl EvaluationContext for TotalCtx {
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.attrs.get(key).cloned()
    }
    fn get_age(&self) -> Option<u32> {
        Some(self.age)
    }
    fn get_income(&self) -> Option<u64> {
        Some(self.income)
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        Some(self.today)
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        Some(self.timestamp)
    }
    fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
        self.regions
            .contains(&(format!("{region_type:?}"), region_id.to_string()))
    }
    fn check_relationship(&self, t: RelationshipType, target: Option<&str>) -> bool {
        self.related
            .contains(&(format!("{t:?}"), target.map(str::to_string)))
    }
    fn get_residency_months(&self) -> Option<u32> {
        Some(self.residency)
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        self.durations.get(&format!("{unit:?}")).copied()
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        self.percents.get(context).copied()
    }
    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.formulas.get(formula).copied()
    }
}

fn pick<T: Clone>(rng: &mut SimRng, items: &[T]) -> T {
    rng.choose(items)
        .cloned()
        .unwrap_or_else(|| items[0].clone())
}

fn random_ctx(rng: &mut SimRng) -> TotalCtx {
    let mut attrs = BTreeMap::new();
    let pools: [(&str, &[&str]); 5] = [
        ("status", &["citizen", "resident", "visitor", "Citizen", ""]),
        (
            "name",
            &["alice", "malice", "bob", "al", "alicia", "x#y", "bobx"],
        ),
        (
            "score",
            &[
                "0",
                "1e-13",
                "10",
                "15",
                "15.0",
                "15.00000000001",
                "15.000000000000002",
                "20",
                "25.5",
                "-3",
                "abc",
                "inf",
                "1e400",
                "NaN",
            ],
        ),
        (
            "hours",
            &["0", "-1e-13", "20", "39.999", "40", "40.5", "-100", "many"],
        ),
        ("weight", &["0", "0.5", "1", "2", "-4"]),
    ];
    for (key, pool) in pools {
        if rng.gen_bool(0.8).unwrap_or(true) {
            attrs.insert(key.to_string(), pick(rng, pool).to_string());
        }
    }
    let mut regions = BTreeSet::new();
    for r in [("Country", "JP"), ("State", "CA")] {
        if rng.gen_bool(0.5).unwrap_or(false) {
            regions.insert((r.0.to_string(), r.1.to_string()));
        }
    }
    let mut related = BTreeSet::new();
    for r in [
        ("Spouse", None),
        ("Employment", Some("acme")),
        ("Employment", Some("other")),
    ] {
        if rng.gen_bool(0.4).unwrap_or(false) {
            related.insert((r.0.to_string(), r.1.map(str::to_string)));
        }
    }
    let units = ["Days", "Weeks", "Months", "Years"];
    TotalCtx {
        age: pick(rng, &[0, 16, 17, 18, 19, 40, 64, 65, 66, u32::MAX]),
        income: pick(rng, &[0, 29_999, 30_000, 30_001, 50_000, SOLVER_INCOME_MAX]),
        residency: pick(rng, &[0, 5, 6, 7, 24]),
        durations: units
            .iter()
            .map(|u| (u.to_string(), pick(rng, &[0, 1, 4, 5, 6, 365])))
            .collect(),
        percents: [("ownership".to_string(), pick(rng, &[0, 24, 25, 26, 100]))]
            .into_iter()
            .collect(),
        today: pick(
            rng,
            &[
                date(2019, 12, 31),
                date(2020, 1, 1),
                date(2022, 6, 15),
                date(2024, 12, 31),
                date(2025, 1, 1),
            ],
        ),
        timestamp: pick(rng, &[0, 1_700_000_000]),
        attrs,
        regions,
        related,
        formulas: [(
            "income * 0.1".to_string(),
            pick(
                rng,
                &[
                    0.0,
                    1e-13,
                    -1e-13,
                    2e-12,
                    -5.0,
                    2999.9,
                    3000.0,
                    3000.5,
                    // Money-sized integers compare exactly; a product one
                    // ulp off an amount still equals it.
                    1e9,
                    1_000_000_001.0,
                    2e10 - 19.0,
                    2e10,
                    1e11 * 1.1,
                ],
            ),
        )]
        .into_iter()
        .collect(),
    }
}

fn bool_lit(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

/// Assertions fixing every fact of the statute's script to `ctx`.
fn pins(statute: &Statute, ctx: &TotalCtx) -> String {
    let mut lowering = Lowering::new(smt::CAPS, Strictness::RejectOpaque);
    let _ = lowering.applies(statute);
    let sig = &lowering.sig;
    let names = Names::new(sig);
    let mut out = String::new();
    for fact in &sig.ints {
        let v: i128 = match fact {
            IntFact::Age => ctx.age.into(),
            IntFact::Income => ctx.income.into(),
            IntFact::Residency => ctx.residency.into(),
            IntFact::Duration(u) => ctx.get_duration(*u).unwrap_or(0).into(),
            IntFact::Percent(c) => ctx.get_percentage(c).unwrap_or(0).into(),
            IntFact::Today => day_number(ctx.today),
        };
        out.push_str(&format!("(assert (= {} {v}))\n", names.int(fact)));
    }
    for fact in &sig.bools {
        let v = match fact {
            BoolFact::Has(k) => ctx.attrs.contains_key(k),
            BoolFact::IsNum(k) => ctx.attrs.get(k).and_then(|s| finite_number(s)).is_some(),
            BoolFact::Region(t, id) => ctx.regions.contains(&(t.clone(), id.clone())),
            BoolFact::Related(t, x) => ctx.related.contains(&(t.clone(), x.clone())),
            BoolFact::Decided(_) | BoolFact::Holds(_) => false,
        };
        out.push_str(&format!(
            "(assert (= {} {}))\n",
            names.boolean(fact),
            bool_lit(v)
        ));
    }
    for (key, use_) in &sig.keys {
        let value = ctx.attrs.get(key);
        for c in &use_.constants {
            let v = value == Some(c);
            out.push_str(&format!(
                "(assert (= {} {}))\n",
                names.eq(key, c),
                bool_lit(v)
            ));
        }
        for p in &use_.patterns {
            let v = value.is_some_and(|s| s.contains(p.as_str()));
            out.push_str(&format!(
                "(assert (= {} {}))\n",
                names.ct(key, p),
                bool_lit(v)
            ));
        }
    }
    for fact in &sig.reals {
        let v = match fact {
            RealFact::Num(k) => ctx.attrs.get(k).and_then(|s| finite_number(s)),
            RealFact::Formula(f) => ctx.formulas.get(f).copied(),
            // Defined from the attribute readings.
            RealFact::Sum(_) => None,
        };
        if let Some(Ok(d)) = v.map(Decimal::from_f64_shortest) {
            out.push_str(&format!(
                "(assert (= {} {}))\n",
                names.real(fact),
                smt::real_lit(d)
            ));
        }
    }
    out
}

/// The largest income the solver runs work with (2^53).
const SOLVER_INCOME_MAX: u64 = 1 << 53;

/// Runs a script through OxiZ.
///
/// OxiZ 0.3.4 computes with 64-bit rationals: it answers `unknown` for the
/// income bound `u64::MAX` (above `i64::MAX`) and can overflow on products
/// of large bounds. The income axiom is therefore narrowed to 2^53 here.
/// This changes no answer the tests compare: every pinned income lies in
/// that range, and a script satisfiable with the narrower axiom is
/// satisfiable with the exported one.
fn solve(script: &str) -> String {
    let script = script.replace(
        "(<= income 18446744073709551615)",
        &format!("(<= income {SOLVER_INCOME_MAX})"),
    );
    let run = std::panic::catch_unwind(|| oxiz_solver::Context::new().execute_script(&script));
    match run {
        Ok(Ok(lines)) => lines.first().cloned().unwrap_or_default(),
        Ok(Err(e)) => format!("error: {e:?}"),
        Err(_) => "solver panicked".into(),
    }
}

#[test]
fn smt_models_are_exactly_the_contexts_where_the_statute_applies() {
    let exporter = SMTLIBExporter::new();
    let mut rng = SimRng::seed_from_u64(20_261_223);
    let mut seen = BTreeMap::new();
    for s in solver_statutes() {
        let script = exporter.try_export_statute(&s);
        let Ok(script) = script else {
            panic!("{} not exported: {script:?}", s.id);
        };
        assert_eq!(solve(&script), "sat", "{} alone\n{script}", s.id);
        for _ in 0..150 {
            let mut ctx = random_ctx(&mut rng);
            // Money-sized formula values times the tolerance factor
            // (1 - 1e-15) overflow OxiZ 0.3.4's 64-bit rationals; the exact
            // evaluator covers them.
            for v in ctx.formulas.values_mut() {
                if v.abs() >= 1e4 {
                    *v = 3000.5;
                }
            }
            let applies = assess(&s, &ctx) == Applicability::Applies;
            let pinned = script.replace("(check-sat)", &format!("{}(check-sat)", pins(&s, &ctx)));
            let expected = if applies { "sat" } else { "unsat" };
            assert_eq!(
                solve(&pinned),
                expected,
                "{}: {ctx:?} -> {:?}\n{pinned}",
                s.id,
                assess(&s, &ctx)
            );
            *seen.entry((s.id.clone(), applies)).or_insert(0) += 1;
        }
    }
    // Both outcomes occur for every statute, so neither side is vacuous.
    for s in solver_statutes() {
        assert!(
            seen.contains_key(&(s.id.clone(), true)),
            "{} never applies",
            s.id
        );
        assert!(
            seen.contains_key(&(s.id.clone(), false)),
            "{} always applies",
            s.id
        );
    }
}

/// The model's value of a real fact in `ctx` (`None` where the attribute
/// does not read as a number; the formulas never depend on it there).
fn real_value(fact: &RealFact, ctx: &TotalCtx) -> Option<Decimal> {
    let shortest = |v: f64| Decimal::from_f64_shortest(v).ok();
    match fact {
        RealFact::Num(k) => ctx
            .attrs
            .get(k)
            .and_then(|s| finite_number(s))
            .and_then(shortest),
        RealFact::Formula(f) => ctx.formulas.get(f).copied().and_then(shortest),
        RealFact::Sum(weights) => weights.iter().try_fold(Decimal::ZERO, |total, (c, k)| {
            let x = real_value(&RealFact::Num(k.clone()), ctx)?;
            total.checked_add(c.checked_mul(x).ok()?).ok()
        }),
    }
}

fn holds(cmp: Cmp, ord: std::cmp::Ordering) -> bool {
    use std::cmp::Ordering::*;
    match cmp {
        Cmp::Lt => ord == Less,
        Cmp::Le => ord != Greater,
        Cmp::Eq => ord == Equal,
        Cmp::Ne => ord != Equal,
        Cmp::Ge => ord != Less,
        Cmp::Gt => ord == Greater,
    }
}

/// The truth of a translated formula in `ctx`, in exact decimal
/// arithmetic: an evaluator written independently of the printers.
fn eval(f: &F, ctx: &TotalCtx) -> bool {
    match f {
        F::True => true,
        F::False => false,
        F::Bool(b) => match b {
            BoolFact::Has(k) => ctx.attrs.contains_key(k),
            BoolFact::IsNum(k) => ctx.attrs.get(k).and_then(|s| finite_number(s)).is_some(),
            BoolFact::Region(t, id) => ctx.regions.contains(&(t.clone(), id.clone())),
            BoolFact::Related(t, x) => ctx.related.contains(&(t.clone(), x.clone())),
            BoolFact::Decided(_) | BoolFact::Holds(_) => false,
        },
        F::Int { fact, cmp, value } => {
            let x: i128 = match fact {
                IntFact::Age => ctx.age.into(),
                IntFact::Income => ctx.income.into(),
                IntFact::Residency => ctx.residency.into(),
                IntFact::Duration(u) => ctx.get_duration(*u).unwrap_or(0).into(),
                IntFact::Percent(c) => ctx.get_percentage(c).unwrap_or(0).into(),
                IntFact::Today => day_number(ctx.today),
            };
            holds(*cmp, x.cmp(value))
        }
        F::StrEq { key, value } => ctx.attrs.get(key) == Some(value),
        F::Contains { key, pattern } => ctx
            .attrs
            .get(key)
            .is_some_and(|v| v.contains(pattern.as_str())),
        F::Real { lhs, cmp } => {
            let total = lhs.terms.iter().try_fold(lhs.constant, |total, (c, fact)| {
                let x = real_value(fact, ctx).unwrap_or(Decimal::ZERO);
                total.checked_add(c.checked_mul(x).ok()?).ok()
            });
            match total {
                Some(t) => holds(*cmp, t.cmp(&Decimal::ZERO)),
                None => panic!("overflow evaluating {lhs:?}"),
            }
        }
        F::And(v) => v.iter().all(|x| eval(x, ctx)),
        F::Or(v) => v.iter().any(|x| eval(x, ctx)),
        F::Not(x) => !eval(x, ctx),
    }
}

/// Every condition of a statute, nested ones included.
fn all_conditions(c: &Condition, out: &mut Vec<Condition>) {
    out.push(c.clone());
    match c {
        Condition::And(a, b) | Condition::Or(a, b) => {
            all_conditions(a, out);
            all_conditions(b, out);
        }
        Condition::Not(a) => all_conditions(a, out),
        Condition::Probabilistic { condition, .. } => all_conditions(condition, out),
        Condition::Composite { conditions, .. } => {
            conditions
                .iter()
                .for_each(|(_, sub)| all_conditions(sub, out));
        }
        _ => {}
    }
}

#[test]
fn translation_is_true_and_false_exactly_where_the_engine_is() {
    let mut rng = SimRng::seed_from_u64(7);
    let mut conditions = Vec::new();
    let all: Vec<Statute> = statutes().into_iter().chain(solver_statutes()).collect();
    for s in &all {
        for c in s
            .preconditions
            .iter()
            .chain(s.exceptions.iter().map(|e| &e.condition))
        {
            all_conditions(c, &mut conditions);
        }
    }
    // Negative constants take the mirrored branch of the tolerance.
    use ComparisonOp::*;
    for op in [
        Equal,
        NotEqual,
        LessThan,
        LessOrEqual,
        GreaterThan,
        GreaterOrEqual,
    ] {
        for v in [-5.0, -3.0, 0.0, 15.0, 3000.0, 1e9, 2e10, 1.1e11] {
            conditions.push(Condition::Calculation {
                formula: "income * 0.1".into(),
                operator: op,
                value: v,
            });
            conditions.push(Condition::Threshold {
                attributes: vec![("score".into(), 1.0)],
                operator: op,
                value: v,
            });
        }
        conditions.push(Condition::Calculation {
            formula: "income * 0.1".into(),
            operator: op,
            value: f64::NAN,
        });
        conditions.push(Condition::Calculation {
            formula: "income * 0.1".into(),
            operator: op,
            value: f64::INFINITY,
        });
    }
    let mut outcomes = BTreeMap::new();
    for _ in 0..300 {
        let ctx = random_ctx(&mut rng);
        for c in &conditions {
            let mut lowering = Lowering::new(smt::CAPS, Strictness::RejectOpaque);
            let tf = match lowering.lower(c) {
                Ok(tf) => tf,
                Err(e) => panic!("{c} not translated: {e}"),
            };
            let engine = c.evaluate(&ctx);
            let (t, f) = (eval(&tf.t, &ctx), eval(&tf.f, &ctx));
            assert_eq!(
                (t, f),
                (matches!(engine, Ok(true)), matches!(engine, Ok(false))),
                "{c}: engine {engine:?} in {ctx:?}"
            );
            *outcomes.entry(format!("{t}{f}")).or_insert(0) += 1;
        }
        for s in &all {
            let mut lowering = Lowering::new(smt::CAPS, Strictness::RejectOpaque);
            let applies = lowering.applies(s).map(|f| eval(&f, &ctx));
            assert_eq!(
                applies,
                Ok(assess(s, &ctx) == Applicability::Applies),
                "{}: {ctx:?}",
                s.id
            );
        }
    }
    // True, false and undecided all occur.
    assert_eq!(outcomes.len(), 3, "{outcomes:?}");
}

fn condition_sat(c: &Condition) -> String {
    match SMTLIBExporter::new().export_condition_script(c) {
        Ok(script) => solve(&script),
        Err(e) => format!("not exported: {e}"),
    }
}

#[test]
fn smt_hand_checked_satisfiability() {
    use ComparisonOp::*;
    // age >= 18 and age < 18.
    assert_eq!(
        condition_sat(&and(age(GreaterOrEqual, 18), age(LessThan, 18))),
        "unsat"
    );
    // An age is a u32: no age above 4294967295.
    assert_eq!(condition_sat(&age(GreaterThan, u32::MAX)), "unsat");
    // A value equal to "xyz" does not contain "abc".
    assert_eq!(
        condition_sat(&and(attr_eq("k", "xyz"), pattern("k", "abc", false))),
        "unsat"
    );
    // Containing "abc" implies containing "b".
    assert_eq!(
        condition_sat(&and(pattern("k", "abc", false), pattern("k", "b", true))),
        "unsat"
    );
    // Containing "ab" without "abc" is possible ("ab" itself).
    assert_eq!(
        condition_sat(&and(pattern("k", "ab", false), pattern("k", "abc", true))),
        "sat"
    );
    // "15" reads as the number 15, which is below 20.
    let score_at_least_20 = Condition::Threshold {
        attributes: vec![("score".into(), 1.0)],
        operator: GreaterOrEqual,
        value: 20.0,
    };
    assert_eq!(
        condition_sat(&and(attr_eq("score", "15"), score_at_least_20.clone())),
        "unsat"
    );
    assert_eq!(
        condition_sat(&and(attr_eq("score", "abc"), score_at_least_20.clone())),
        "unsat"
    );
    assert_eq!(
        condition_sat(&and(attr_eq("score", "25"), score_at_least_20)),
        "sat"
    );
    // A missing attribute makes a pattern neither true nor false, so its
    // negation is not true either.
    assert_eq!(
        condition_sat(&and(not(has("k")), not(pattern("k", "a", false)))),
        "unsat"
    );
    // Tolerance near zero: the absolute 1e-12 applies, so f = 1e-13 equals
    // 0 for the engine, and no f equal to 0 reaches 1e-11.
    let calc = |operator: ComparisonOp, value: f64| Condition::Calculation {
        formula: "f".into(),
        operator,
        value,
    };
    assert!(crate::numeric::approx_eq(1e-13, 0.0));
    assert!(!crate::numeric::approx_eq(1e-11, 0.0));
    assert_eq!(
        condition_sat(&and(calc(Equal, 0.0), calc(GreaterOrEqual, 1e-13))),
        "sat"
    );
    assert_eq!(
        condition_sat(&and(calc(Equal, 0.0), calc(GreaterOrEqual, 1e-11))),
        "unsat"
    );
    // The orderings agree with the tolerant equality: equal to 0 is not
    // less than 0, but is at most 0. (With a non-zero constant the bound
    // `v / (1 - 1e-15)` overflows OxiZ 0.3.4's 64-bit rationals; the
    // translation of non-zero constants is checked by the exact evaluator
    // in `translation_is_true_and_false_exactly_where_the_engine_is`.)
    assert_eq!(
        condition_sat(&and(calc(Equal, 0.0), calc(LessThan, 0.0))),
        "unsat"
    );
    assert_eq!(
        condition_sat(&and(calc(Equal, 0.0), calc(LessOrEqual, 0.0))),
        "sat"
    );
    assert_eq!(
        condition_sat(&and(calc(Equal, 0.0), calc(GreaterThan, 0.0))),
        "unsat"
    );
    // The engine never decides a Custom condition; the exact export refuses it.
    assert!(
        condition_sat(&Condition::Custom {
            description: "x".into()
        })
        .starts_with("not exported")
    );
}

#[test]
fn smt_conditions_that_used_to_export_as_true_are_now_constraints() {
    use ComparisonOp::*;
    // 0.1.6 exported every condition other than Age, Income, And, Or and
    // Not as `true`.
    let exporter = SMTLIBExporter::new();
    let region = Condition::Geographic {
        region_type: RegionType::Country,
        region_id: "JP".into(),
    };
    assert_eq!(exporter.export_condition(&region), "region_0");
    assert_eq!(exporter.export_condition(&has("k")), "has_0");
    assert_eq!(
        exporter.export_condition(&Condition::ResidencyDuration {
            operator: GreaterOrEqual,
            months: 6
        }),
        "(>= residency_months 6)"
    );
    // A Custom condition is an opaque predicate in the lenient output and
    // an error in the exact one.
    let custom = Condition::Custom {
        description: "good faith".into(),
    };
    assert_eq!(
        exporter.export_condition(&custom),
        "(and decided_0 holds_0)"
    );
    assert!(matches!(
        exporter.try_export_condition(&custom),
        Err(FormalExportError::Unsupported { .. })
    ));
    let growth = Condition::Temporal {
        base_value: 1.0,
        reference_time: 0,
        rate: 0.05,
        operator: GreaterThan,
        target_value: 2.0,
    };
    assert!(exporter.try_export_condition(&growth).is_err());
}

#[test]
fn different_conditions_never_share_an_opaque_name() {
    let exporter = Lean4Exporter::new();
    let a = exporter.export_condition(&Condition::Custom {
        description: "a".into(),
    });
    let b = exporter.export_condition(&Condition::Custom {
        description: "b".into(),
    });
    assert_ne!(a, b);
    let r1 = Condition::DateRange {
        start: Some(date(2020, 1, 1)),
        end: None,
    };
    let r2 = Condition::DateRange {
        start: Some(date(2021, 1, 1)),
        end: None,
    };
    // 0.1.6 printed every date range as the same `date_range_check`.
    assert_ne!(
        exporter.export_condition(&r1),
        exporter.export_condition(&r2)
    );
    assert_eq!(
        exporter.export_condition(&r1),
        "(Nat.le 737425 (Entity.today e))"
    );
    assert_ne!(
        CoqExporter::new().export_condition(&r1),
        CoqExporter::new().export_condition(&r2)
    );
}

#[test]
fn day_numbers_match_the_calendar() {
    // 2020-01-01 is day 737425 counting 0001-01-01 as day 1 (proleptic
    // Gregorian): 2019 full years = 2019*365 + 489 leap days = 737424 days.
    assert_eq!(2019 * 365 + (2019 / 4 - 2019 / 100 + 2019 / 400), 737_424);
    assert_eq!(day_number(date(2020, 1, 1)), 737_425);
    assert_eq!(day_number(date(1, 1, 1)), 1);
}

fn lean_check(source: &str) -> Vec<String> {
    use oxilean_elab::frontend::{
        DeclStatus, EnvSetup, FrontendOptions, Severity, elaborate_source, environment,
    };
    let shim = "axiom Nat.le : Nat → Nat → Prop\naxiom Nat.lt : Nat → Nat → Prop\n";
    let (mut env, failures) = environment(EnvSetup::Prelude);
    let mut problems: Vec<String> = failures.iter().map(|f| format!("{f:?}")).collect();
    let file = elaborate_source(
        &format!("{shim}{source}"),
        &mut env,
        &FrontendOptions::default(),
    );
    for d in &file.diagnostics {
        if d.severity == Severity::Error {
            problems.push(format!("{:?}", d.message));
        }
    }
    for d in &file.decls {
        if d.status != DeclStatus::Checked {
            problems.push(format!("{:?}: {:?}", d.name, d.status));
        }
    }
    if file.decls.is_empty() {
        problems.push("no declarations".into());
    }
    problems
}

#[test]
fn lean_modules_type_check() {
    let mut all = statutes();
    all.push(
        statute("opaque")
            .with_precondition(Condition::Custom {
                description: "good \"faith\"".into(),
            })
            .with_precondition(Condition::Temporal {
                base_value: 1.0,
                reference_time: 0,
                rate: 0.05,
                operator: ComparisonOp::GreaterThan,
                target_value: 2.0,
            }),
    );
    let module = Lean4Exporter::new().export_module(&all);
    let problems = lean_check(&module);
    assert!(problems.is_empty(), "{problems:#?}\n{module}");
    for s in &all {
        let ident = super::ir::sanitize(&s.id);
        assert!(module.contains(&format!(
            "noncomputable def {ident}_applies (e : LegalReasoning.Entity)"
        )));
        assert!(module.contains(&format!("axiom {ident}_rule")));
    }
    // The strict export refuses the Custom condition.
    assert!(Lean4Exporter::new().try_export_module(&all).is_err());
    assert!(Lean4Exporter::new().try_export_module(&statutes()).is_ok());
}

#[test]
fn lean_rejects_ill_typed_text_like_the_old_output() {
    // What 0.1.6 printed for `age >= 18`: `age` was declared a predicate
    // (`Nat → Prop`) and compared with a number.
    let old = "axiom age : Nat → Prop\ndef s1_preconditions : Prop :=\n  age ≥ 18\n";
    assert!(!lean_check(old).is_empty());
}

#[test]
fn duplicate_identifiers_are_refused_or_renamed() {
    let both = vec![statute("a-b"), statute("a.b")];
    assert!(matches!(
        Lean4Exporter::new().try_export_module(&both),
        Err(FormalExportError::DuplicateIdentifier { .. })
    ));
    let lenient = Lean4Exporter::new().export_module(&both);
    assert!(lenient.contains("a_b_applies") && lenient.contains("a_b_2_applies"));
    assert!(TLAPlusExporter::new().try_export_module(&both).is_err());
    assert!(AlloyExporter::new().try_export_module(&both).is_err());
    assert!(CoqExporter::new().try_export_module(&both).is_err());
}

fn adult_with_status() -> Statute {
    use ComparisonOp::*;
    statute("s1")
        .with_precondition(age(GreaterOrEqual, 18))
        .with_exception(StatuteException::new(
            "v",
            "visitor",
            attr_eq("status", "visitor"),
        ))
}

#[test]
fn coq_output_matches_the_hand_checked_text() {
    let coq = CoqExporter::new().export_module(&[adult_with_status()]);
    let expected = "\
Parameter Entity : Type.
Parameter entity_age : Entity -> N.
Parameter entity_has_attr : Entity -> string -> Prop.
(* The attribute's value (meaningful where entity_has_attr holds). *)
Parameter entity_attr : Entity -> string -> string.
Parameter grants : Entity -> string -> Prop.

(* Statute s1: Test statute *)
Definition s1_preconditions (e : Entity) : Prop :=
  ((entity_age e) >= 18)%N.
Definition s1_applies (e : Entity) : Prop :=
  (((entity_age e) >= 18)%N /\\ (~ ((entity_has_attr e \"status\") /\\ (entity_attr e \"status\" = \"visitor\")))).
Definition s1_effect (e : Entity) : Prop :=
  grants e \"Benefit\".
(* Legal rule: where the statute applies, its effect follows. *)
Axiom s1_rule : forall e : Entity, s1_applies e -> s1_effect e.

End LegalReasoning.
";
    assert!(coq.contains("Require Import Coq.NArith.NArith."));
    assert!(coq.contains("Module LegalReasoning.\n\n"));
    assert!(coq.ends_with(expected), "{coq}");
    // Quotes are doubled in Coq strings; non-ASCII text is refused by the
    // strict export.
    assert_eq!(
        CoqExporter::new().export_condition(&attr_eq("k", "say \"hi\"")),
        "((entity_has_attr e \"k\") /\\ (entity_attr e \"k\" = \"say \"\"hi\"\"\"))"
    );
    assert!(matches!(
        CoqExporter::new().try_export_condition(&attr_eq("k", "日本")),
        Err(FormalExportError::Unrepresentable(_))
    ));
}

#[test]
fn tla_output_matches_the_hand_checked_text() {
    let tla = TLAPlusExporter::new().export_module(&[adult_with_status()]);
    for line in [
        "---- MODULE LegalReasoning ----",
        "EXTENDS Naturals, Integers, Sequences, TLC",
        "VARIABLES\n  entity_age,\n  entity_attr,\n  entity_has,\n  applied\n",
        "TypeOK ==\n  /\\ entity_age \\in 0..4294967295\n  /\\ entity_has \\in [{\"status\"} -> BOOLEAN]\n  /\\ entity_attr \\in [{\"status\"} -> STRING]\n  /\\ applied \\subseteq StatuteIds\n",
        "Applies_s1 == ((entity_age >= 18) /\\ ~(entity_has[\"status\"] /\\ (entity_attr[\"status\"] = \"visitor\")))",
        "Apply_s1 ==\n  /\\ Applies_s1\n  /\\ \"s1\" \\notin applied\n  /\\ applied' = applied \\cup {\"s1\"}\n  /\\ UNCHANGED facts\n",
        "Init == TypeOK /\\ applied = {}",
        "Next == Apply_s1",
        "Spec == Init /\\ [][Next]_vars",
        "Effects == \"s1\" :> \"Grant: Benefit\"",
        "====",
    ] {
        assert!(tla.contains(line), "missing {line:?} in\n{tla}");
    }
}

#[test]
fn alloy_output_matches_the_hand_checked_text() {
    let als = AlloyExporter::new()
        .export_module(&[adult_with_status().with_precondition(pattern("name", "li", false))]);
    for line in [
        "module LegalReasoning",
        "one sig K0 extends Key {} // attribute \"name\"",
        "one sig K1 extends Key {} // attribute \"status\"",
        "sig Value { contains: set Pattern }",
        "one sig V0 extends Value {} // \"visitor\"",
        "one sig P0 extends Pattern {} // contains \"li\"",
        "  entity_age: one Int,\n  attrs: Key -> lone Value",
        "all e: Entity | e.entity_age >= 0",
        "  V0.contains = none",
        "pred applies_s1[e: Entity] {\n  ((e.entity_age >= 18) and (some e.attrs[K0]) and (P0 in e.attrs[K0].contains) and (not ((some e.attrs[K1]) and (e.attrs[K1] = V0))))\n}",
        // 18 needs 6 signed bits; Alloy's default 4 would wrap it.
        "run applies_s1 for 3 but 6 Int",
    ] {
        assert!(als.contains(line), "missing {line:?} in\n{als}");
    }
}

#[test]
fn old_api_still_produces_text() {
    let s = adult_with_status();
    assert!(
        CoqExporter::with_module("TaxLaw")
            .export_module(std::slice::from_ref(&s))
            .contains("Module TaxLaw.")
    );
    assert!(
        Lean4Exporter::with_namespace("TaxLaw")
            .export_module(std::slice::from_ref(&s))
            .contains("namespace TaxLaw")
    );
    assert!(
        CoqExporter::new()
            .export_statute(&s)
            .contains("Axiom s1_rule")
    );
    assert!(
        Lean4Exporter::new()
            .export_statute(&s)
            .contains("axiom s1_rule")
    );
    let smt = SMTLIBExporter::new().export_statute(&s);
    assert!(smt.contains("(declare-const age Int)"));
    assert!(smt.contains("(assert s1_applies)"));
    assert!(smt.ends_with("(check-sat)\n"));
    assert_eq!(solve(&smt), "sat");
    let compound = and(
        age(ComparisonOp::GreaterOrEqual, 18),
        income(ComparisonOp::LessThan, 50000),
    );
    assert_eq!(
        CoqExporter::new().export_condition(&compound),
        "(((entity_age e) >= 18)%N /\\ ((entity_income e) < 50000)%N)"
    );
    assert_eq!(
        Lean4Exporter::new().export_condition(&compound),
        "((Nat.le 18 (Entity.age e)) ∧ (Nat.lt (Entity.income e) 50000))"
    );
}

#[test]
fn deep_alternating_nesting_stays_small() {
    // T(c) copies T and F of its children, so an alternating nest grows like
    // the Fibonacci numbers; past the size budget the nest becomes opaque.
    let mut c = has("a");
    for i in 0..40 {
        c = and(not(c), has(&format!("k{i}")));
    }
    let lean = Lean4Exporter::new().export_condition(&c);
    assert!(
        lean.contains("Entity.decided e"),
        "{}",
        &lean[..lean.len().min(500)]
    );
    assert!(lean.len() < 20_000_000);
    // The exact export refuses it.
    assert!(matches!(
        SMTLIBExporter::new().try_export_condition(&c),
        Err(FormalExportError::Unsupported { .. })
    ));
    // A shallow nest is translated in full.
    let mut shallow = has("a");
    for i in 0..5 {
        shallow = and(not(shallow), has(&format!("k{i}")));
    }
    assert!(SMTLIBExporter::new().try_export_condition(&shallow).is_ok());
}

#[test]
fn comment_text_cannot_end_a_line_comment() {
    // Review finding: the TLA+ exporter replaced only '\n' in its `\*`
    // comments, so a carriage return in a statute id started a new line
    // of the module ("x\rEvil == TRUE" defined `Evil`).
    let hostile = "x\rEvil == TRUE\u{85}More == 1\u{2028}Sep == 2\u{2029}Par == 3\nNl == 4";
    let statute = Statute::new(hostile, hostile, Effect::new(EffectType::Grant, "Benefit"))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let breaks = [
        '\r', '\n', '\u{85}', '\u{2028}', '\u{2029}', '\u{b}', '\u{c}',
    ];
    let outputs = [
        (
            "tla",
            TLAPlusExporter::new().export_module(std::slice::from_ref(&statute)),
        ),
        (
            "alloy",
            AlloyExporter::new().export_module(std::slice::from_ref(&statute)),
        ),
    ];
    for (name, text) in outputs {
        for line in text.split(|c| breaks.contains(&c)) {
            let line = line.trim_start();
            for injected in ["Evil ==", "More ==", "Sep ==", "Par ==", "Nl =="] {
                assert!(
                    !line.starts_with(injected),
                    "{name}: {injected:?} escaped its comment:\n{text}"
                );
            }
        }
    }
}

/// One formal reading: the exporters' translation against
/// [`crate::formal::lower`].
mod differential;
