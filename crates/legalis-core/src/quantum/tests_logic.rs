//! Tests of the oracle compiler, the QUBO encoder, the hybrid evaluator and
//! the entailment procedure. Expected values come from
//! [`Condition::evaluate`] in a context built for each assignment, or from
//! hand calculation; never from the code under test.

use super::*;
use crate::{
    AttributeBasedContext, ComparisonOp, DurationUnit, Effect, EffectType, EvaluationContext,
    RegionType, RelationshipType,
};
use chrono::NaiveDate;

/// A context in which attribute `k` is present exactly when bit `k` of
/// `bits` is set (keys "a", "b", "c", ...).
fn attrs_ctx(keys: &[&str], bits: usize) -> AttributeBasedContext {
    let mut map = HashMap::new();
    for (i, k) in keys.iter().enumerate() {
        if bits & (1 << i) != 0 {
            map.insert((*k).to_string(), "yes".to_string());
        }
    }
    AttributeBasedContext::new(map)
}

fn has(k: &str) -> Condition {
    Condition::has_attribute(k)
}

/// Conditions over HasAttribute atoms a, b, c that exercise every
/// skeleton node kind.
fn sample_conditions() -> Vec<Condition> {
    vec![
        has("a"),
        has("a").and(has("b")),
        has("a").or(has("b")),
        has("a").not(),
        has("a").and(has("b").or(has("c").not())),
        has("a").or(has("a")),
        has("a").and(has("a")),
        has("a").and(has("b")).or(has("a").not().and(has("c"))),
        Condition::probabilistic(Box::new(has("b")), 0.9, 0.5).or(has("c")),
        Condition::probabilistic(Box::new(has("b")), 0.2, 0.5).or(has("c")),
        Condition::probabilistic(Box::new(has("b")), 0.2, 1.0).and(has("c")),
        Condition::probabilistic(Box::new(has("a")), 0.1, 0.0).and(has("c")),
        Condition::composite(
            vec![(0.5, Box::new(has("a"))), (0.6, Box::new(has("b")))],
            1.0,
        )
        .or(has("c").and(has("a"))),
    ]
}

/// Maps an atom assignment of `oracle` to the attribute bits of the
/// context. Atoms must be HasAttribute or Composite/other conditions; for
/// HasAttribute the attribute is the atom.
fn expected_for(condition: &Condition, atoms: &[Condition], assignment: usize) -> Option<bool> {
    // Only HasAttribute atoms can be set independently.
    let mut keys = Vec::new();
    for a in atoms {
        match a {
            Condition::HasAttribute { key } => keys.push(key.as_str()),
            _ => return None,
        }
    }
    condition.evaluate(&attrs_ctx(&keys, assignment)).ok()
}

#[test]
fn oracle_matches_truth_table_and_restores_ancillas() {
    let mut rng = crate::sim_rng::SimRng::seed_from_u64(1);
    for condition in sample_conditions() {
        let oracle = CompiledOracle::compile(&condition).expect("compile");
        let k = oracle.atoms().len();
        let out = oracle.output_qubit();
        for assignment in 0..(1usize << k) {
            let mut state =
                StateVector::basis_state(oracle.num_qubits(), assignment).expect("state");
            state.run(oracle.circuit(), &mut rng).expect("run");
            let value = if let Some(v) = expected_for(&condition, oracle.atoms(), assignment) {
                v
            } else {
                // Composite atom: evaluate the whole with the atom values
                // only through the skeleton is not independent; such
                // conditions are covered by the context test below.
                continue;
            };
            let expected_index = assignment | (usize::from(value) << out);
            let probs = state.probabilities();
            assert!(
                (probs[expected_index] - 1.0).abs() < 1e-12,
                "{condition:?} assignment {assignment}: expected basis state {expected_index}"
            );
        }
    }
}

#[test]
fn oracle_with_composite_atom_matches_evaluate_in_every_context() {
    // The composite is an atom whose value depends on a and b; enumerate
    // contexts over a, b, c and set each atom qubit from evaluate().
    let condition = sample_conditions().pop().expect("sample");
    let oracle = CompiledOracle::compile(&condition).expect("compile");
    for bits in 0..8usize {
        let ctx = attrs_ctx(&["a", "b", "c"], bits);
        let mut index = 0;
        for (q, atom) in oracle.atoms().iter().enumerate() {
            if atom.evaluate(&ctx).expect("atom") {
                index |= 1 << q;
            }
        }
        let mut state = StateVector::basis_state(oracle.num_qubits(), index).expect("state");
        state.run_unitary(oracle.circuit()).expect("run");
        let p1 = state.probability_of_one(oracle.output_qubit()).expect("p");
        let expected = condition.evaluate(&ctx).expect("evaluate");
        assert_eq!(p1 > 0.5, expected, "bits {bits}");
    }
}

#[test]
fn from_condition_measures_share_of_satisfying_assignments() {
    // a AND b: one of four assignments satisfies.
    let circuit = QuantumCircuit::try_from_condition(&has("a").and(has("b"))).expect("compile");
    // The 0.1.6 circuit had two qubits and ignored the operands.
    assert!(circuit.num_qubits() >= 4);
    let mut state = StateVector::new(circuit.num_qubits()).expect("state");
    let unitary: Vec<QuantumGate> = circuit
        .gates()
        .iter()
        .filter(|g| !matches!(g, QuantumGate::Measure(_)))
        .cloned()
        .collect();
    let mut c = QuantumCircuit::new(circuit.num_qubits());
    for g in unitary {
        c.add_gate(g);
    }
    state.run_unitary(&c).expect("run");
    let out = circuit.num_qubits() - 1;
    let p = state.probability_of_one(out).expect("p");
    assert!((p - 0.25).abs() < 1e-12, "{p}");
    assert!(matches!(circuit.gates().last(), Some(QuantumGate::Measure(q)) if *q == out));
}

#[test]
#[allow(deprecated)]
fn from_condition_reports_excessive_depth() {
    let mut c = has("a");
    for _ in 0..150 {
        c = c.not();
    }
    assert!(matches!(
        QuantumCircuit::try_from_condition(&c),
        Err(QuantumError::TooDeep { .. })
    ));
    assert!(
        QuantumCircuit::from_condition(&c)
            .metadata("error")
            .is_some()
    );
}

/// Every assignment of all QUBO variables, by brute force, without the
/// code under test: `problem.evaluate` is the 0.1.6 energy function.
fn min_penalty_per_atom_assignment(enc: &ConditionQubo) -> Vec<f64> {
    let n = enc.problem().num_vars;
    let k = enc.atoms().len();
    let mut best = vec![f64::INFINITY; 1 << k];
    for x in 0..(1usize << n) {
        let bits: Vec<bool> = (0..n).map(|i| x & (1 << i) != 0).collect();
        let e = enc.problem().evaluate(&bits) + enc.offset();
        let atom = x & ((1 << k) - 1);
        if e < best[atom] {
            best[atom] = e;
        }
    }
    best
}

#[test]
fn qubo_ground_states_are_exactly_the_satisfying_assignments() {
    for condition in sample_conditions() {
        let enc = ConditionQubo::encode(&condition).expect("encode");
        assert!(enc.problem().num_vars <= 16, "{condition:?}");
        let mins = min_penalty_per_atom_assignment(&enc);
        for (assignment, min) in mins.iter().enumerate() {
            let Some(expected) = expected_for(&condition, enc.atoms(), assignment) else {
                continue;
            };
            if expected {
                assert!(min.abs() < 1e-12, "{condition:?} {assignment}: {min}");
            } else {
                assert!(*min >= 1.0 - 1e-12, "{condition:?} {assignment}: {min}");
            }
        }
    }
}

#[test]
#[allow(deprecated)]
fn statute_to_qubo_encodes_the_preconditions() {
    let statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "g"))
        .with_precondition(has("a"))
        .with_precondition(has("b").not());
    let optimizer = QuantumAnnealingOptimizer::new(7, 50);
    let enc = optimizer
        .statute_to_condition_qubo(&statute)
        .expect("encode");
    let problem = optimizer.statute_to_qubo(&statute);
    // The 0.1.6 encoding ignored the statute: optimizer.num_vars variables
    // with a fixed -1 diagonal.
    assert_eq!(problem.num_vars, enc.problem().num_vars);
    assert_ne!(problem.num_vars, 7);
    let (best, e) = problem.try_brute_force_minimum().expect("brute force");
    assert!((e + enc.offset()).abs() < 1e-12);
    // Atom 0 is "a", atom 1 is "b": the unique satisfying assignment is
    // a present, b absent.
    assert_eq!(enc.atoms()[0], has("a"));
    assert!(best[0] && !best[1]);
    let empty = Statute::new("e", "E", Effect::new(EffectType::Grant, "g"));
    assert_eq!(optimizer.statute_to_qubo(&empty).num_vars, 0);
}

#[test]
fn qubo_gadget_values_by_hand() {
    // NOT gadget on a single atom: x = a, z = NOT a, out = z.
    let enc = ConditionQubo::encode(&has("a").not()).expect("encode");
    assert_eq!(enc.problem().num_vars, 2);
    // a=0, z=1 is the only zero-penalty state (a NOT-satisfying assignment).
    assert_eq!(enc.penalty(&[false, true]).expect("p"), 0.0);
    // a=1, z=0: gadget satisfied (0), output false (1) => 1.
    assert_eq!(enc.penalty(&[true, false]).expect("p"), 1.0);
    // a=0, z=0: gadget violated (1), output false (1) => 2.
    assert_eq!(enc.penalty(&[false, false]).expect("p"), 2.0);
    // a=1, z=1: gadget violated (1), output true (0) => 1.
    assert_eq!(enc.penalty(&[true, true]).expect("p"), 1.0);
}

struct Person {
    age: Option<u32>,
    income: Option<u64>,
}

impl EvaluationContext for Person {
    fn get_attribute(&self, _key: &str) -> Option<String> {
        None
    }
    fn get_age(&self) -> Option<u32> {
        self.age
    }
    fn get_income(&self) -> Option<u64> {
        self.income
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        None
    }
    fn check_geographic(&self, _r: RegionType, _id: &str) -> bool {
        false
    }
    fn check_relationship(&self, _r: RelationshipType, _t: Option<&str>) -> bool {
        false
    }
    fn get_residency_months(&self) -> Option<u32> {
        None
    }
    fn get_duration(&self, _u: DurationUnit) -> Option<u32> {
        None
    }
    fn get_percentage(&self, _c: &str) -> Option<u32> {
        None
    }
    fn evaluate_formula(&self, _f: &str) -> Option<f64> {
        None
    }
}

#[test]
fn hybrid_in_context_equals_classical_evaluation() {
    let condition = Condition::age(ComparisonOp::GreaterOrEqual, 18).and(
        Condition::income(ComparisonOp::LessThan, 50_000)
            .or(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
    );
    let evaluator = DefaultHybridEvaluator::new().with_shots(200).with_seed(3);
    for (age, income) in [(16, 10_000), (30, 40_000), (30, 90_000), (70, 90_000)] {
        let ctx = Person {
            age: Some(age),
            income: Some(income),
        };
        let classical = condition.evaluate(&ctx).expect("evaluate");
        let r = evaluator
            .evaluate_with_context(&condition, &ctx)
            .expect("hybrid");
        assert_eq!(r.classical_result, Some(classical));
        assert_eq!(r.quantum_result, Some(classical));
        assert_eq!(r.ones, if classical { 200 } else { 0 });
        // All 200 shots agree: Wilson lower bound of 200/200.
        let (lo, _) = wilson_interval(200, 200).expect("wilson");
        assert!((r.confidence - lo).abs() < 1e-15);
        assert!(r.unknown_atoms.is_empty());
    }
}

#[test]
fn hybrid_unknown_atom_gives_probability_not_an_answer() {
    // age >= 18 OR income < 50000 with income unknown and age 16: the
    // answer depends on the unknown atom, half of its values satisfy.
    let condition = Condition::age(ComparisonOp::GreaterOrEqual, 18)
        .or(Condition::income(ComparisonOp::LessThan, 50_000));
    let ctx = Person {
        age: Some(16),
        income: None,
    };
    let r = DefaultHybridEvaluator::new()
        .evaluate_with_context(&condition, &ctx)
        .expect("hybrid");
    assert_eq!(r.classical_result, None);
    assert_eq!(r.quantum_result, None);
    assert!((r.satisfaction_probability - 0.5).abs() < 1e-12);
    assert_eq!(r.confidence, 0.0);
    assert_eq!(r.unknown_atoms.len(), 1);
    // Short-circuit: age 20 decides the OR although income is unknown.
    let adult = Person {
        age: Some(20),
        income: None,
    };
    let r = DefaultHybridEvaluator::new()
        .evaluate_with_context(&condition, &adult)
        .expect("hybrid");
    assert_eq!(r.quantum_result, Some(true));
    assert_eq!(r.classical_result, Some(true));
}

#[test]
fn hybrid_readout_error_lowers_confidence() {
    let condition = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    let ctx = Person {
        age: Some(30),
        income: None,
    };
    let r = DefaultHybridEvaluator::new()
        .with_shots(2000)
        .with_readout_error(0.1)
        .with_seed(11)
        .evaluate_with_context(&condition, &ctx)
        .expect("hybrid");
    assert_eq!(r.quantum_result, Some(true));
    // About 90 % of shots read 1; the bound of 3 standard deviations is
    // 3 * sqrt(2000 * 0.1 * 0.9) = 40.
    assert!((r.ones as i64 - 1800).abs() < 41, "{}", r.ones);
    let (lo, _) = wilson_interval(r.ones, 2000).expect("wilson");
    assert!((r.confidence - lo).abs() < 1e-15);
    assert!(r.confidence < 0.95 && r.confidence > 0.85);
    assert!(
        DefaultHybridEvaluator::new()
            .with_readout_error(0.7)
            .evaluate_with_context(&condition, &ctx)
            .is_err()
    );
}

#[test]
fn wilson_interval_matches_reference_values() {
    // Computed with python3 from Wilson (1927), z = 1.959963984540054.
    let (lo, hi) = wilson_interval(900, 1000).expect("w");
    assert!((lo - 0.879_848_036_804_651_6).abs() < 1e-12);
    assert!((hi - 0.917_090_556_406_904_3).abs() < 1e-12);
    let (lo, hi) = wilson_interval(5, 10).expect("w");
    assert!((lo - 0.236_593_090_512_564).abs() < 1e-12);
    assert!((hi - 0.763_406_909_487_436).abs() < 1e-12);
    let (lo, _) = wilson_interval(1000, 1000).expect("w");
    assert!((lo - 0.996_173_241_514_444_9).abs() < 1e-12);
    assert!(wilson_interval(1, 0).is_err());
}

#[test]
fn context_free_pipeline_answers_satisfiability() {
    let evaluator = DefaultHybridEvaluator::new();
    // a AND NOT a is unsatisfiable; the 0.1.6 pipeline reported true for
    // every And.
    let contradiction = has("a").and(has("a").not());
    let r = evaluator.evaluate_hybrid(&contradiction);
    assert_eq!(r.quantum_result, Some(false));
    assert!(!r.classical_result);
    assert_eq!(r.confidence, 1.0);
    // a OR b is satisfiable; the 0.1.6 pipeline reported false for every Or.
    let r = evaluator.evaluate_hybrid(&has("a").or(has("b")));
    assert_eq!(r.quantum_result, Some(true));
    assert!(r.classical_result);
    let table = evaluator.classical_preprocess(&has("a").or(has("b")));
    assert_eq!(table, vec![false, true, true, true]);
    let p = DefaultHybridEvaluator::satisfying_probability(&table).expect("p");
    assert!((p - 0.75).abs() < 1e-12);
}

fn age(op: ComparisonOp, v: u32) -> Condition {
    Condition::age(op, v)
}

#[test]
fn entailment_decides_numeric_implications() {
    let vqe = VqeEntailmentSolver::new(3, 100);
    let ge21 = age(ComparisonOp::GreaterOrEqual, 21);
    let ge18 = age(ComparisonOp::GreaterOrEqual, 18);
    assert!(vqe.entails(&ge21, &ge18));
    // The 0.1.6 solver answered true for everything.
    assert!(!vqe.entails(&ge18, &ge21));
    let check = vqe.try_entails(&ge18, &ge21).expect("decide");
    assert!(!check.entailed);
    assert!(
        check
            .counterexample
            .as_deref()
            .is_some_and(|c| c.contains("Age"))
    );
    // Strict versus non-strict bounds.
    assert!(vqe.entails(&age(ComparisonOp::GreaterThan, 17), &ge18));
    assert!(!vqe.entails(&age(ComparisonOp::GreaterThan, 16), &ge18));
    assert!(vqe.entails(
        &age(ComparisonOp::Equal, 30),
        &ge18.clone().and(age(ComparisonOp::LessThan, 31))
    ));
    assert!(vqe.entails(&ge18.clone().not(), &age(ComparisonOp::LessThan, 18)));
    // Missing age: age < 18 does not entail NOT(age >= 18)'s complement
    // trivially; an absent age makes both fail, so this holds.
    assert!(vqe.entails(&age(ComparisonOp::LessThan, 18), &ge18.clone().not()));
    let income = Condition::income(ComparisonOp::LessThan, 30_000);
    assert!(vqe.entails(
        &income,
        &Condition::income(ComparisonOp::LessOrEqual, 50_000)
    ));
    assert!(!vqe.entails(&income, &Condition::income(ComparisonOp::LessThan, 20_000)));
}

#[test]
fn entailment_with_attributes_custom_and_dates() {
    let vqe = VqeEntailmentSolver::new(3, 100);
    let eq = Condition::attribute_equals("status", "married");
    assert!(vqe.entails(&eq, &Condition::has_attribute("status")));
    assert!(!vqe.entails(&Condition::has_attribute("status"), &eq));
    assert!(vqe.entails(
        &eq,
        &Condition::in_set("status", vec!["married".to_string(), "widowed".to_string()])
    ));
    assert!(!vqe.entails(
        &Condition::in_set("status", vec!["married".to_string(), "widowed".to_string()]),
        &eq
    ));
    let a = Condition::custom("disabled");
    let b = Condition::custom("veteran");
    assert!(vqe.entails(&a.clone().and(b.clone()), &a));
    assert!(!vqe.entails(&a, &b));
    assert!(vqe.entails(&a, &a.clone().or(b.clone())));
    let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day);
    let inner = Condition::DateRange {
        start: d(2024, 3, 1),
        end: d(2024, 6, 30),
    };
    let outer = Condition::DateRange {
        start: d(2024, 1, 1),
        end: d(2024, 12, 31),
    };
    assert!(vqe.entails(&inner, &outer));
    assert!(!vqe.entails(&outer, &inner));
    assert!(vqe.entails(
        &Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".to_string()
        },
        &Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".to_string()
        }
    ));
}

#[test]
fn entailment_refuses_what_it_cannot_decide() {
    let vqe = VqeEntailmentSolver::new(3, 100);
    let pattern = Condition::matches_pattern("name", "Ltd");
    assert!(matches!(
        vqe.try_entails(&pattern, &pattern),
        Err(QuantumError::UnsupportedCondition(_))
    ));
    // Undecided is not "entailed".
    assert!(!vqe.entails(&pattern, &pattern));
}

#[test]
fn satisfiability_beyond_the_limit_is_undecided_not_false() {
    let evaluator = DefaultHybridEvaluator::new();
    let keys: Vec<String> = (0..11).map(|i| format!("k{i}")).collect();
    let mut wide = has(&keys[0]);
    for k in &keys[1..] {
        wide = wide.or(has(k));
    }
    assert!(matches!(
        evaluator.try_is_satisfiable(&wide),
        Err(QuantumError::SearchSpaceTooLarge { .. })
    ));
    let r = evaluator.evaluate_hybrid(&wide);
    assert_eq!(r.quantum_result, None);
    assert_eq!(r.confidence, 0.0);
    // Ten atoms fit (20 qubits).
    let mut ten = has(&keys[0]);
    for k in &keys[1..10] {
        ten = ten.and(has(k));
    }
    assert!(evaluator.try_is_satisfiable(&ten).expect("decided"));
    assert!(
        !evaluator
            .try_is_satisfiable(&has("a").and(has("a").not()))
            .expect("decided")
    );
}

#[test]
fn a_statute_too_deep_to_encode_is_an_error_not_an_empty_problem() {
    // Review finding: statute_to_qubo returned the empty problem of a
    // statute without preconditions, so the solver saw "always applies".
    let mut c = has("a");
    for _ in 0..101 {
        c = c.not();
    }
    let deep = Statute::new("d", "D", Effect::new(EffectType::Grant, "g")).with_precondition(c);
    let optimizer = QuantumAnnealingOptimizer::new(3, 10);
    assert!(matches!(
        optimizer.statute_to_condition_qubo(&deep),
        Err(QuantumError::TooDeep { .. })
    ));
    let empty = Statute::new("e", "E", Effect::new(EffectType::Grant, "g"));
    let enc = optimizer
        .statute_to_condition_qubo(&empty)
        .expect("empty encodes");
    assert_eq!(enc.problem().num_vars, 0);
}

/// Parameters that `Condition::evaluate` refuses (a threshold or
/// probability outside [0, 1], an empty Composite, a negative weight) are
/// refused by the compilers too: no atom stands for an evaluation error.
#[test]
fn compilers_refuse_what_the_evaluator_refuses() {
    let refused = [
        Condition::probabilistic(Box::new(has("b")), 0.2, -1.0).and(has("c")),
        Condition::probabilistic(Box::new(has("b")), 5.0, 2.0),
        Condition::composite(vec![], 0.0),
        Condition::composite(vec![(-1.0, Box::new(has("a")))], 0.5),
    ];
    for condition in refused {
        assert!(
            condition
                .evaluate(&attrs_ctx(&["a", "b", "c"], 0b111))
                .is_err(),
            "{condition:?}"
        );
        assert!(
            matches!(
                CompiledOracle::compile(&condition),
                Err(QuantumError::InvalidInput(_))
            ),
            "{condition:?}"
        );
        assert!(
            matches!(
                ConditionQubo::encode(&condition),
                Err(QuantumError::InvalidInput(_))
            ),
            "{condition:?}"
        );
    }
}
