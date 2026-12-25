//! Tests of the executed quantum verification paths. Reference values were
//! computed independently (closed forms quoted at each test).

use super::grover::{
    GroverRun, GroverSearch, SearchVerdict, applicability_condition, atom_probabilities,
};
use super::pq_proof::post_quantum_family;
use super::qubo::{anneal_statute, statute_qubo};
use super::run::{HybridMeasurement, NOT_CHECKED_PREFIX, QuantumRunOptions, hybrid_result};
use super::timing::Stopwatch;
use super::*;
use crate::checks::logic::Decision;
use legalis_core::clock::FixedClock;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

/// A stopwatch that returns scripted readings (the last one repeats).
#[derive(Debug)]
struct ScriptedStopwatch {
    readings: Mutex<VecDeque<Duration>>,
}

impl ScriptedStopwatch {
    fn millis(readings: &[u64]) -> Self {
        Self {
            readings: Mutex::new(readings.iter().map(|m| Duration::from_millis(*m)).collect()),
        }
    }
}

impl Stopwatch for ScriptedStopwatch {
    fn elapsed(&self) -> Duration {
        let mut r = self.readings.lock().unwrap_or_else(|e| e.into_inner());
        if r.len() > 1 {
            r.pop_front().unwrap_or_default()
        } else {
            r.front().copied().unwrap_or_default()
        }
    }
}

fn statute(id: &str, preconditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(EffectType::Grant, "grant"));
    s.preconditions = preconditions;
    s
}

fn age_ge(v: u32) -> Condition {
    Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: v,
    }
}

fn income_ge(v: u64) -> Condition {
    Condition::Income {
        operator: ComparisonOp::GreaterOrEqual,
        value: v,
    }
}

fn has(key: &str) -> Condition {
    Condition::HasAttribute {
        key: key.to_string(),
    }
}

fn not(c: Condition) -> Condition {
    Condition::Not(Box::new(c))
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

fn clock() -> Result<FixedClock, VerifierError> {
    FixedClock::from_unix_seconds(1_780_272_000)
        .ok_or_else(|| VerifierError::invalid_input("clock"))
}

#[test]
fn grover_amplitudes_match_the_closed_form() -> Result<(), VerifierError> {
    // Three atoms, one satisfying assignment (all true): after k
    // iterations P = sin^2((2k+1) theta) with sin^2 theta = 1/8:
    // k = 1: 25/32 = 0.78125, k = 2: 121/128 = 0.9453125.
    let condition = and(age_ge(18), and(income_ge(1000), has("resident")));
    let p1 = atom_probabilities(&condition, 1)?;
    let p2 = atom_probabilities(&condition, 2)?;
    assert!((p1[7] - 0.78125).abs() < 1e-12, "{}", p1[7]);
    assert!((p2[7] - 0.9453125).abs() < 1e-12, "{}", p2[7]);
    assert!((p2.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    // Zero iterations: the uniform superposition.
    let p0 = atom_probabilities(&condition, 0)?;
    assert!(p0.iter().all(|p| (p - 0.125).abs() < 1e-12));
    Ok(())
}

#[test]
fn grover_finds_the_unique_assignment() -> Result<(), VerifierError> {
    let s = statute(
        "unique",
        vec![not(age_ge(18)), income_ge(1000), has("resident")],
    );
    let run = GroverSearch::new().search_statute(&s, &mut SimRng::seed_from_u64(3))?;
    let SearchVerdict::Witness { literals } = &run.verdict else {
        return Err(VerifierError::invalid_input(format!("{:?}", run.verdict)));
    };
    let value = |c: &Condition| literals.iter().find(|(a, _)| a == c).map(|(_, v)| *v);
    assert_eq!(value(&age_ge(18)), Some(false));
    assert_eq!(value(&income_ge(1000)), Some(true));
    assert_eq!(value(&has("resident")), Some(true));
    // The circuit depends on the condition: Toffoli gates of the oracle,
    // one measurement per atom.
    let counts = run.circuit.gate_counts();
    assert!(counts.get("Toffoli").copied().unwrap_or(0) > 0);
    assert_eq!(counts.get("Measure"), Some(&3));
    assert!(run.measurements >= 1);
    Ok(())
}

#[test]
fn spurious_assignments_are_refined_away() -> Result<(), VerifierError> {
    // The skeleton a AND b is satisfiable, the statute is not.
    let s = statute(
        "contradiction",
        vec![
            age_ge(21),
            Condition::Age {
                operator: ComparisonOp::LessThan,
                value: 18,
            },
        ],
    );
    let run = GroverSearch::new().search_statute(&s, &mut SimRng::seed_from_u64(1))?;
    assert_eq!(run.verdict, SearchVerdict::NoneFound);
    assert!(run.refinements >= 1);
    // A refinement limit of 0 leaves it undecided.
    let run = GroverSearch::new()
        .with_max_refinements(0)
        .search_statute(&s, &mut SimRng::seed_from_u64(1))?;
    assert!(matches!(run.verdict, SearchVerdict::Undecided { .. }));
    Ok(())
}

#[test]
fn contradictory_statute_does_not_pass() {
    let config = QuantumConfig {
        enable_quantum_resistant_proofs: false,
        enable_quantum_annealing: true,
        enable_hybrid_verification: true,
        ..QuantumConfig::default()
    };
    let s = statute(
        "dead",
        vec![
            age_ge(21),
            Condition::Age {
                operator: ComparisonOp::LessThan,
                value: 18,
            },
        ],
    );
    let result = QuantumVerifier::new(config).verify_statutes(&[s]);
    assert!(!result.passed);
    assert!(
        result
            .recommendations
            .iter()
            .any(|r| r.contains("can never apply"))
    );
    // Both simulated paths agree with the classical "no".
    assert!(result.hybrid_results[0].performance.accuracy_match);
}

#[test]
fn applicable_statute_passes_every_path_with_a_signer() -> Result<(), VerifierError> {
    let key = SigningKey::generate_with(
        SignatureAlgorithm::Ed25519MlDsa65,
        &mut DeterministicRng::from_seed([4; 32]),
    )?;
    let config = QuantumConfig {
        enable_quantum_annealing: true,
        enable_hybrid_verification: true,
        ..QuantumConfig::default()
    };
    let c = clock()?;
    let sw = ScriptedStopwatch::millis(&[0]);
    let options = QuantumRunOptions::new(&c, &sw).signer(&key).seed(11);
    let s = statute("adult", vec![age_ge(18), income_ge(1000)]);
    let report =
        QuantumVerifier::new(config).verify_statutes_with(std::slice::from_ref(&s), &options);
    assert!(report.result.passed, "{:?}", report.result.recommendations);
    assert_eq!(report.result.proofs.len(), 1);
    report.result.proofs[0].verify_with_key(&s, key.public_key())?;
    assert_eq!(report.result.proofs[0].security_level, 192);
    assert!(report.statutes[0].passed());
    Ok(())
}

#[test]
fn default_run_without_a_signer_is_not_a_pass() {
    let s = statute("adult", vec![age_ge(18)]);
    let result = QuantumVerifier::new(QuantumConfig::default()).verify_statutes(&[s]);
    assert!(!result.passed);
    assert!(result.proofs.is_empty());
    assert!(
        result
            .recommendations
            .iter()
            .any(|r| r.contains(NOT_CHECKED_PREFIX) && r.contains("signing key"))
    );
    assert!(result.total_qubits_used > 0);
}

#[test]
fn hybrid_reports_measured_times_and_disagreement() -> Result<(), VerifierError> {
    // Readings: classical 0 -> 3 ms, search 3 -> 10 ms.
    let sw = ScriptedStopwatch::millis(&[0, 3, 3, 10]);
    let c = clock()?;
    let options = QuantumRunOptions::new(&c, &sw);
    let verifier = QuantumVerifier::new(QuantumConfig::default());
    let s = statute("adult", vec![age_ge(18)]);
    let (result, measurement) =
        verifier.hybrid_verify_with(&s, &options, &mut SimRng::seed_from_u64(5));
    assert_eq!(measurement.classical_time, Duration::from_millis(3));
    assert_eq!(measurement.search_time, Duration::from_millis(7));
    assert_eq!(result.classical_result.time_ms, 3);
    assert_eq!(result.quantum_result.time_ms, 7);
    assert!((result.performance.speedup_factor - 3.0 / 7.0).abs() < 1e-12);
    assert!(result.performance.accuracy_match);
    assert!(result.classical_result.passed && result.quantum_result.passed);

    // A search that found nothing while a case exists: disagreement.
    let run = GroverRun {
        verdict: SearchVerdict::NoneFound,
        oracle_calls: 0,
        measurements: 1,
        refinements: 0,
        qubits: 2,
        circuit: QuantumCircuit::new(2, 1, "x".to_string()),
    };
    let measurement = HybridMeasurement {
        classical: Decision::Yes { evidence: None },
        classical_time: Duration::from_millis(1),
        search: Ok(run),
        search_time: Duration::from_millis(1),
    };
    let result = hybrid_result(&s, &QuantumConfig::default(), &measurement);
    assert!(!result.performance.accuracy_match);
    assert!(!result.quantum_result.passed);
    Ok(())
}

#[test]
fn benchmark_reports_measured_durations() -> Result<(), VerifierError> {
    // Three repetitions: classical 2, 2, 9 ms; simulated 5, 5, 5 ms.
    let sw = ScriptedStopwatch::millis(&[0, 2, 2, 7, 7, 9, 9, 14, 14, 23, 23, 28]);
    let statutes = vec![statute("adult", vec![age_ge(18)])];
    let m = QuantumSupremacyBenchmark::measure(
        &statutes,
        3,
        &GroverSearch::new(),
        &sw,
        &mut SimRng::seed_from_u64(2),
    )?;
    let ms = |v: &[Duration]| v.iter().map(|d| d.as_millis()).collect::<Vec<_>>();
    assert_eq!(ms(&m.classical_runs), vec![2, 2, 9]);
    assert_eq!(ms(&m.simulated_runs), vec![5, 5, 5]);
    // Mean classical 13/3 ms (rounded 4), simulated 5 ms; classical was
    // faster on average and in 2 of 3 repetitions.
    assert_eq!(m.benchmark.classical_time_estimate_ms, 4);
    assert_eq!(m.benchmark.quantum_time_ms, 5);
    assert!((m.benchmark.confidence - 2.0 / 3.0).abs() < 1e-12);
    assert!((m.speedup - 13.0 / 15.0).abs() < 1e-6);
    assert_eq!(m.benchmark.advantage_type, QuantumAdvantageType::None);
    assert!(
        QuantumSupremacyBenchmark::measure(
            &statutes,
            1,
            &GroverSearch::new(),
            &sw,
            &mut SimRng::seed_from_u64(2)
        )
        .is_err()
    );
    Ok(())
}

/// Brute force over every assignment of a QUBO.
fn qubo_minimum_where(problem: &QUBOProblem, keep: impl Fn(&[bool]) -> bool) -> Option<f64> {
    let n = problem.num_variables;
    let mut best: Option<f64> = None;
    for index in 0u32..(1 << n) {
        let x: Vec<bool> = (0..n).map(|i| index & (1 << i) != 0).collect();
        if keep(&x) {
            let e = problem.evaluate(&x);
            best = Some(best.map_or(e, |b: f64| b.min(e)));
        }
    }
    best
}

#[test]
fn statute_qubo_ground_states_are_the_satisfying_assignments() -> Result<(), VerifierError> {
    // (a OR b) AND NOT c, plus an exception d: the statute applies for
    // (a or b) and not c and not d.
    let mut s = statute(
        "q",
        vec![
            Condition::Or(Box::new(age_ge(18)), Box::new(income_ge(1000))),
            not(has("c")),
        ],
    );
    s.exceptions.push(legalis_core::StatuteException {
        id: "e".to_string(),
        description: "e".to_string(),
        condition: has("d"),
    });
    let qubo = statute_qubo(&s)?;
    let index_of = |c: &Condition| qubo.atoms.iter().position(|a| a == c);
    let (a, b, c, d) = (
        index_of(&age_ge(18)).unwrap_or(usize::MAX),
        index_of(&income_ge(1000)).unwrap_or(usize::MAX),
        index_of(&has("c")).unwrap_or(usize::MAX),
        index_of(&has("d")).unwrap_or(usize::MAX),
    );
    assert!(qubo.problem.num_variables <= 16);
    for atoms in 0u32..16 {
        let bit = |i: u32| atoms & (1 << i) != 0;
        let (va, vb, vc, vd) = (bit(0), bit(1), bit(2), bit(3));
        let satisfied = (va || vb) && !vc && !vd;
        let min = qubo_minimum_where(&qubo.problem, |x| {
            x[a] == va && x[b] == vb && x[c] == vc && x[d] == vd
        })
        .unwrap_or(f64::NAN);
        let penalty = min + qubo.offset;
        if satisfied {
            assert!(penalty.abs() < 1e-9, "{atoms}: {penalty}");
        } else {
            assert!(penalty >= 1.0 - 1e-9, "{atoms}: {penalty}");
        }
    }
    Ok(())
}

#[test]
fn success_probability_is_the_measured_hit_rate() -> Result<(), VerifierError> {
    // One variable with coefficient -1: every run reaches -1.
    let mut trivial = QUBOProblem::new(1, "t".to_string());
    trivial.add_coefficient(0, 0, -1.0);
    let annealer = QuantumAnnealer::new(AnnealingConfig::default());
    let result = annealer.try_solve(&trivial)?;
    assert_eq!(result.success_probability, 1.0);
    assert_eq!(result.energy, -1.0);
    assert_eq!(result.metadata.schedule, "geometric");

    // A frustrated 12-variable problem with one sweep per run: not every
    // run reaches the best energy (0.1.6 reported min(e^{-E/T}, 1) = 1 for
    // every E <= 0).
    let mut hard = QUBOProblem::new(12, "h".to_string());
    for i in 0..12usize {
        hard.add_coefficient(i, i, ((i * 5) % 7) as f64 - 3.0);
        for j in (i + 1)..12 {
            if (i + 2 * j) % 3 != 0 {
                hard.add_coefficient(i, j, ((i * 7 + j * 13) % 11) as f64 - 5.0);
            }
        }
    }
    let config = AnnealingConfig {
        num_steps: 12,
        initial_temperature: 10.0,
        final_temperature: 5.0,
        num_repetitions: 16,
    };
    let result = QuantumAnnealer::new(config).with_seed(9).try_solve(&hard)?;
    let hits = result.success_probability * 16.0;
    assert!((hits - hits.round()).abs() < 1e-12);
    assert!(
        result.success_probability < 1.0,
        "{}",
        result.success_probability
    );
    assert!(result.success_probability > 0.0);
    let minimum = qubo_minimum_where(&hard, |_| true).unwrap_or(f64::NAN);
    assert!(result.energy >= minimum - 1e-9);
    assert_eq!(result.num_steps, 12);

    // Invalid configurations are errors, not NaN.
    let zero = AnnealingConfig {
        num_repetitions: 0,
        ..AnnealingConfig::default()
    };
    assert!(QuantumAnnealer::new(zero).try_solve(&trivial).is_err());
    Ok(())
}

#[test]
fn annealing_is_checked_classically() -> Result<(), VerifierError> {
    let annealer = QuantumAnnealer::new(AnnealingConfig::default());
    let dead = statute(
        "dead",
        vec![
            age_ge(21),
            Condition::Age {
                operator: ComparisonOp::LessThan,
                value: 18,
            },
        ],
    );
    let check = anneal_statute(&dead, &annealer, 8, &mut SimRng::seed_from_u64(1))?;
    assert_eq!(check.verdict, SearchVerdict::NoneFound);
    assert!(check.refinements >= 1);
    let alive = statute("alive", vec![age_ge(18), not(has("banned"))]);
    let check = anneal_statute(&alive, &annealer, 8, &mut SimRng::seed_from_u64(1))?;
    assert!(check.verdict.is_witness());
    Ok(())
}

#[test]
fn signed_proofs_verify_and_every_edit_is_rejected() -> Result<(), VerifierError> {
    let key = SigningKey::generate_with(
        SignatureAlgorithm::MlDsa87,
        &mut DeterministicRng::from_seed([1; 32]),
    )?;
    let other = SigningKey::generate_with(
        SignatureAlgorithm::MlDsa87,
        &mut DeterministicRng::from_seed([2; 32]),
    )?;
    let s = statute("adult", vec![age_ge(18)]);
    let c = clock()?;
    let proof = QuantumResistantProof::try_sign(&s, PostQuantumAlgorithm::Dilithium, &key, &c)?;
    assert_eq!(proof.security_level, 256);
    assert_eq!(proof.metadata.timestamp, 1_780_272_000);
    proof.verify_with_key(&s, key.public_key())?;

    let edited = statute("adult", vec![age_ge(21)]);
    assert!(proof.verify_with_key(&edited, key.public_key()).is_err());
    assert!(proof.verify_with_key(&s, other.public_key()).is_err());
    let mut later = proof.clone();
    later.metadata.timestamp += 1;
    assert!(later.verify_with_key(&s, key.public_key()).is_err());
    let mut weaker = proof.clone();
    weaker.security_level = 128;
    assert!(weaker.verify_with_key(&s, key.public_key()).is_err());
    let mut flipped = proof.clone();
    if let Some(byte) = flipped.proof_data.last_mut() {
        *byte ^= 1;
    }
    assert!(flipped.verify_with_key(&s, key.public_key()).is_err());
    // A 0.1.6 proof: zero bytes.
    let old = QuantumResistantProof {
        algorithm: PostQuantumAlgorithm::Dilithium,
        proof_data: vec![0; 2420],
        public_key: vec![0; 1312],
        security_level: 128,
        metadata: ProofMetadata {
            statute_id: "adult".to_string(),
            timestamp: 0,
            properties: vec!["quantum-resistant".to_string()],
        },
    };
    assert!(old.verify_with_key(&s, key.public_key()).is_err());
    #[allow(deprecated)]
    {
        assert!(!proof.verify());
        let unsigned = QuantumResistantProof::new(PostQuantumAlgorithm::Dilithium, "x".into(), 128);
        assert!(unsigned.proof_data.is_empty() && !unsigned.verify());
    }
    Ok(())
}

#[test]
fn non_signature_schemes_are_refused() -> Result<(), VerifierError> {
    let key = SigningKey::generate_with(
        SignatureAlgorithm::Ed25519MlDsa65,
        &mut DeterministicRng::from_seed([3; 32]),
    )?;
    let s = statute("adult", vec![age_ge(18)]);
    let c = clock()?;
    for algorithm in [
        PostQuantumAlgorithm::Kyber,
        PostQuantumAlgorithm::McEliece,
        PostQuantumAlgorithm::Rainbow,
        PostQuantumAlgorithm::SIKE,
    ] {
        let err = QuantumResistantProof::try_sign(&s, algorithm, &key, &c).err();
        assert!(err.is_some_and(|e| e.is_unsupported()), "{algorithm:?}");
    }
    // Family mismatch and a classical key.
    assert!(QuantumResistantProof::try_sign(&s, PostQuantumAlgorithm::SPHINCS, &key, &c).is_err());
    let classical = SigningKey::generate_with(
        SignatureAlgorithm::Ed25519,
        &mut DeterministicRng::from_seed([5; 32]),
    )?;
    assert!(
        QuantumResistantProof::try_sign(&s, PostQuantumAlgorithm::Dilithium, &classical, &c)
            .err()
            .is_some_and(|e| e.is_unsupported())
    );
    assert_eq!(post_quantum_family(SignatureAlgorithm::Ed25519), None);
    Ok(())
}

#[test]
fn sphincs_proofs_verify() -> Result<(), VerifierError> {
    let key = SigningKey::generate_with(
        SignatureAlgorithm::SlhDsaSha2_128f,
        &mut DeterministicRng::from_seed([6; 32]),
    )?;
    let s = statute("adult", vec![age_ge(18)]);
    let proof =
        QuantumResistantProof::try_sign(&s, PostQuantumAlgorithm::SPHINCS, &key, &clock()?)?;
    assert_eq!(proof.security_level, 128);
    proof.verify_with_key(&s, key.public_key())?;
    Ok(())
}

#[test]
fn applicability_condition_covers_exceptions() {
    let mut s = statute("x", vec![age_ge(18)]);
    assert_eq!(applicability_condition(&s), Some(age_ge(18)));
    s.exceptions.push(legalis_core::StatuteException {
        id: "e".to_string(),
        description: "e".to_string(),
        condition: has("d"),
    });
    assert_eq!(
        applicability_condition(&s),
        Some(and(age_ge(18), not(has("d"))))
    );
    assert_eq!(applicability_condition(&statute("none", vec![])), None);
}

#[test]
fn wide_circuits_are_not_checked() -> Result<(), VerifierError> {
    let conditions: Vec<Condition> = (0..12).map(|i| has(&format!("k{i}"))).collect();
    let s = statute("wide", conditions);
    let err = GroverSearch::new()
        .search_statute(&s, &mut SimRng::seed_from_u64(1))
        .err();
    assert!(err.is_some_and(|e| e.is_unsupported()));
    // Through the verifier: "not checked" on both simulated paths, never
    // "failed", and no pass.
    let config = QuantumConfig {
        enable_quantum_resistant_proofs: false,
        enable_hybrid_verification: true,
        ..QuantumConfig::default()
    };
    let c = clock()?;
    let sw = ScriptedStopwatch::millis(&[0]);
    let report =
        QuantumVerifier::new(config).verify_statutes_with(&[s], &QuantumRunOptions::new(&c, &sw));
    assert!(!report.result.passed);
    let findings = &report.statutes[0].findings;
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(findings.iter().all(|f| f.starts_with(NOT_CHECKED_PREFIX)));
    Ok(())
}

#[test]
fn verify_statutes_runs_the_condition_circuit() {
    // 0.1.6 produced H on every qubit, a CNOT chain, one phase gate and a
    // measurement of every qubit, whatever the condition.
    let config = QuantumConfig {
        enable_quantum_resistant_proofs: false,
        ..QuantumConfig::default()
    };
    let s = statute("two", vec![age_ge(18), income_ge(1000)]);
    let result = QuantumVerifier::new(config).verify_statutes(&[s]);
    assert!(result.passed, "{:?}", result.recommendations);
    let circuit = &result.circuits[0];
    let counts = circuit.gate_counts();
    assert!(counts.get("Toffoli").copied().unwrap_or(0) > 0);
    assert_eq!(counts.get("Measure"), Some(&2));
    assert!(circuit.num_qubits > 2);
    assert_eq!(result.total_qubits_used, circuit.num_qubits);
}
