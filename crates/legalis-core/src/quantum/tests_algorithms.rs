//! Tests of the simulator, the Ising conversion, simulated annealing, QAOA
//! and VQE. Reference values were computed independently with python3
//! (complex arithmetic on 2^n amplitudes) or by exhaustive enumeration with
//! test-local energy functions.

use super::*;
use crate::sim_rng::SimRng;

#[test]
fn gate_sequence_matches_python_amplitudes() {
    let mut c = QuantumCircuit::new(3);
    for g in [
        QuantumGate::H(0),
        QuantumGate::RY(1, 0.7),
        QuantumGate::CNOT(0, 1),
        QuantumGate::RZ(0, 0.3),
        QuantumGate::Y(1),
        QuantumGate::H(2),
        QuantumGate::Toffoli(0, 1, 2),
        QuantumGate::Z(2),
        QuantumGate::RY(2, -1.1),
    ] {
        c.add_gate(g);
    }
    let mut s = StateVector::new(3).expect("state");
    s.run_unitary(&c).expect("run");
    // python3, little-endian, Qiskit gate definitions.
    let expected = [
        (-0.008_450_762_602_552_028, -0.055_915_244_051_802_98),
        (0.023_150_966_903_221_798, -0.153_180_490_958_051_45),
        (0.023_150_966_903_221_798, 0.153_180_490_958_051_45),
        (-0.008_450_762_602_552_028, 0.055_915_244_051_802_98),
        (0.035_234_305_756_074_59, 0.233_131_008_171_002_3),
        (-0.096_524_809_035_642_09, 0.638_665_231_543_921_5),
        (-0.096_524_809_035_642_09, -0.638_665_231_543_921_5),
        (0.035_234_305_756_074_59, -0.233_131_008_171_002_3),
    ];
    for (i, (re, im)) in expected.iter().enumerate() {
        let (r, m) = s.amplitude(i).expect("amp");
        assert!(
            (r - re).abs() < 1e-12 && (m - im).abs() < 1e-12,
            "index {i}: {r} {m}"
        );
    }
}

#[test]
fn simulator_rejects_invalid_gates_and_sizes() {
    let mut s = StateVector::new(2).expect("state");
    assert!(s.apply_gate(&QuantumGate::X(2)).is_err());
    assert!(s.apply_gate(&QuantumGate::CNOT(1, 1)).is_err());
    assert!(s.apply_gate(&QuantumGate::RZ(0, f64::NAN)).is_err());
    assert!(s.apply_gate(&QuantumGate::Measure(0)).is_err());
    assert!(matches!(
        StateVector::new(MAX_SIMULATED_QUBITS + 1),
        Err(QuantumError::TooManyQubits { .. })
    ));
}

#[test]
fn measurement_collapses_and_follows_born_rule() {
    // RY(θ)|0> has P(1) = sin^2(θ/2); θ = 2π/3 gives 3/4.
    let theta = 2.0 * std::f64::consts::PI / 3.0;
    let mut rng = SimRng::seed_from_u64(5);
    let mut ones = 0;
    for _ in 0..4000 {
        let mut s = StateVector::new(1).expect("s");
        s.apply_gate(&QuantumGate::RY(0, theta)).expect("g");
        if s.measure(0, &mut rng).expect("m") {
            ones += 1;
            assert!((s.probability_of_one(0).expect("p") - 1.0).abs() < 1e-12);
        }
    }
    // 4000 * 0.75 = 3000, sd = sqrt(4000 * 0.75 * 0.25) ≈ 27.4.
    assert!((ones - 3000i32).abs() < 110, "{ones}");
}

/// The Ising energy straight from its definition (test-local).
fn ising_energy(h: &[f64], j: &[((usize, usize), f64)], s: &[bool]) -> f64 {
    let v = |i: usize| if s[i] { 1.0 } else { -1.0 };
    h.iter().enumerate().map(|(i, hi)| hi * v(i)).sum::<f64>()
        + j.iter().map(|((a, b), w)| w * v(*a) * v(*b)).sum::<f64>()
}

#[test]
fn ising_to_qubo_preserves_every_energy() {
    let h = [1.0, -0.5, 0.25];
    let j = [((0, 1), 2.0), ((1, 0), -1.0), ((1, 2), 0.75), ((2, 2), 0.7)];
    let mut model = IsingModel::new(3);
    for (i, hi) in h.iter().enumerate() {
        model.add_field(i, *hi);
    }
    for ((a, b), w) in j {
        model.add_coupling(a, b, w);
    }
    let solver = ConstraintSatSolver::new(3);
    let via_solver = solver.ising_to_qubo(&model).expect("qubo");
    let q = model.to_qubo().expect("qubo");
    // Σ J - Σ h = (2 - 1 + 0.75 + 0.7) - (1 - 0.5 + 0.25) = 1.7
    assert!((q.offset - 1.7).abs() < 1e-12);
    for x in 0..8usize {
        let s: Vec<bool> = (0..3).map(|i| x & (1 << i) != 0).collect();
        let expected = ising_energy(&h, &j, &s);
        // The 0.1.6 conversion copied J and h without substituting
        // s = 2x - 1 and failed here.
        assert!(
            (q.problem.evaluate(&s) + q.offset - expected).abs() < 1e-12,
            "{x}"
        );
        assert!((via_solver.problem.evaluate(&s) + via_solver.offset - expected).abs() < 1e-12);
        assert!((model.energy(&s).expect("e") - expected).abs() < 1e-12);
    }
}

#[test]
fn constraint_solver_satisfies_its_constraints() {
    let mut solver = ConstraintSatSolver::new(4);
    solver.add_constraint(0, 1, 1.0); // differ
    solver.add_constraint(1, 2, -1.0); // equal
    solver.add_constraint(2, 3, 1.0); // differ
    let x = solver.solve();
    assert_eq!(x.len(), 4);
    assert_ne!(x[0], x[1]);
    assert_eq!(x[1], x[2]);
    assert_ne!(x[2], x[3]);
    let mut bad = ConstraintSatSolver::new(2);
    bad.add_constraint(0, 5, 1.0);
    assert!(bad.solve().is_empty());
    assert!(bad.try_solve(&mut SimRng::seed_from_u64(1)).is_err());
}

/// Exhaustive minimum with a test-local energy (Σ Q_ij x_i x_j).
fn brute_min(q: &[((usize, usize), f64)], n: usize) -> f64 {
    (0..(1usize << n))
        .map(|x| {
            q.iter()
                .filter(|((i, j), _)| x & (1 << i) != 0 && x & (1 << j) != 0)
                .map(|(_, v)| v)
                .sum::<f64>()
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn annealing_finds_brute_force_optimum_on_random_qubos() {
    let mut source = SimRng::seed_from_u64(2024);
    for trial in 0..10 {
        let n = 12;
        let mut terms = Vec::new();
        let mut problem = QuboProblem::new(n);
        for i in 0..n {
            for j in i..n {
                if source.gen_f64() < 0.4 {
                    // Integer coefficients in [-5, 5] keep energies exact.
                    let v = (source.gen_range_u64(0, 11).unwrap_or(5) as f64) - 5.0;
                    if v != 0.0 {
                        problem.add_coefficient(i, j, v);
                        terms.push(((i, j), v));
                    }
                }
            }
        }
        let expected = brute_min(&terms, n);
        let optimizer = QuantumAnnealingOptimizer::new(n, 300).with_temperatures(10.0, 0.05);
        let mut rng = SimRng::seed_from_u64(trial);
        let r = optimizer.try_solve(&problem, &mut rng).expect("anneal");
        assert_eq!(r.energy, expected, "trial {trial}");
        assert_eq!(problem.evaluate(&r.solution), expected);
        let (_, exact) = problem.try_brute_force_minimum().expect("bf");
        assert_eq!(exact, expected);
    }
}

#[test]
fn annealing_is_reproducible_and_validates_input() {
    let mut p = QuboProblem::new(3);
    p.add_coefficient(0, 1, -2.0);
    p.add_coefficient(1, 2, 3.0);
    let o = QuantumAnnealingOptimizer::new(3, 20);
    let a = o.try_solve(&p, &mut SimRng::seed_from_u64(9)).expect("a");
    let b = o.try_solve(&p, &mut SimRng::seed_from_u64(9)).expect("b");
    assert_eq!(a, b);
    let mut bad = QuboProblem::new(2);
    bad.add_coefficient(0, 3, 1.0);
    assert!(o.try_solve(&bad, &mut SimRng::seed_from_u64(1)).is_err());
    assert!(bad.try_evaluate(&[false, false]).is_err());
    assert!(
        QuantumAnnealingOptimizer::new(2, 10)
            .with_temperatures(0.0, 1.0)
            .try_solve(&p, &mut SimRng::seed_from_u64(1))
            .is_err()
    );
}

/// MaxCut on the triangle as a QUBO minimising -cut.
fn triangle_maxcut() -> QuboProblem {
    let mut p = QuboProblem::new(3);
    for u in 0..3 {
        p.add_coefficient(u, u, -2.0);
    }
    for (u, v) in [(0, 1), (1, 2), (0, 2)] {
        p.add_coefficient(u, v, 2.0);
    }
    p
}

#[test]
fn qaoa_triangle_expectations_match_python_and_closed_form() {
    let qaoa = QaoaOptimizer::new(3, 1);
    let p = triangle_maxcut();
    // python3 state-vector simulation of e^{-iβB} e^{-iγC}|+++>, C = -cut;
    // they agree with Wang et al., PRA 97, 022304 (2018), at -γ.
    for (g, b, cut) in [
        (0.3, 0.2, 1.176_347_260_854_413),
        (1.0, 0.5, 0.127_831_693_677_716_02),
        (-0.7, 1.1, 0.389_759_530_953_607_6),
    ] {
        let e = qaoa.expected_energy(&p, &[g], &[b]).expect("qaoa");
        assert!((-e - cut).abs() < 1e-12, "{g} {b}: {}", -e);
    }
}

#[test]
fn qaoa_optimisation_reaches_the_p1_optimum() {
    let qaoa = QaoaOptimizer::new(3, 1);
    let p = triangle_maxcut();
    let mut rng = SimRng::seed_from_u64(42);
    let r = qaoa
        .optimize(&p, &VariationalConfig::default(), &mut rng)
        .expect("optimize");
    // A grid search in python3 gives max <cut> = 1.99997 at p = 1; the
    // supremum is the maximum cut, 2.
    assert!(-r.expected_energy > 1.999, "{}", -r.expected_energy);
    assert!(-r.expected_energy <= 2.0 + 1e-9);
    assert_eq!(r.best_sampled_energy, -2.0);
    assert_eq!(r.parameters.len(), 2);
    assert!(r.circuit.to_qiskit().contains("qc.measure(2, 2)"));
    assert!(qaoa.circuit_for(&p, &[0.1, 0.2], &[0.3]).is_err());
    assert!(
        QaoaOptimizer::new(2, 1)
            .circuit_for(&p, &[0.1], &[0.2])
            .is_err()
    );
}

#[test]
fn vqe_finds_the_ground_state() {
    let mut p = QuboProblem::new(3);
    let terms = [
        ((0, 0), 1.0),
        ((1, 1), -2.0),
        ((2, 2), 0.5),
        ((0, 1), -1.5),
        ((1, 2), -1.0),
    ];
    for ((i, j), v) in terms {
        p.add_coefficient(i, j, v);
    }
    let min = brute_min(&terms, 3);
    // Hand check: x = (0, 1, 0) gives -2; (1, 1, 0) gives -2.5;
    // (0, 1, 1) gives -2.5; (1, 1, 1) gives 1 - 2 + 0.5 - 1.5 - 1 = -3.
    assert_eq!(min, -3.0);
    let vqe = VqeEntailmentSolver::new(3, 600);
    let mut rng = SimRng::seed_from_u64(8);
    let r = vqe
        .minimize(&p, 1, &VariationalConfig::default(), &mut rng)
        .expect("vqe");
    assert!(r.expected_energy - min < 1e-3, "{}", r.expected_energy);
    assert_eq!(r.most_likely, vec![true, true, true]);
    assert_eq!(r.best_sampled_energy, min);
}

#[test]
fn qaoa_gate_decomposition_equals_the_diagonal_cost_unitary() {
    // e^{-iγC} applied as a diagonal phase, then the mixer, must give the
    // same state as the emitted RZ/CNOT gates up to a global phase, so the
    // same probabilities.
    let mut p = QuboProblem::new(3);
    for ((i, j), v) in [
        ((0, 0), 1.5),
        ((1, 1), -0.5),
        ((0, 1), 2.0),
        ((1, 2), -1.25),
        ((2, 0), 0.75),
    ] {
        p.add_coefficient(i, j, v);
    }
    let (gamma, beta) = (0.37, 0.81);
    let qaoa = QaoaOptimizer::new(3, 1);
    let circuit = qaoa.circuit_for(&p, &[gamma], &[beta]).expect("circuit");
    let mut by_gates = StateVector::new(3).expect("s");
    by_gates.run_unitary(&circuit).expect("run");

    let mut by_phase = StateVector::new(3).expect("s");
    for q in 0..3 {
        by_phase.apply_gate(&QuantumGate::H(q)).expect("h");
    }
    by_phase.apply_diagonal_phase(|x| {
        let bits: Vec<bool> = (0..3).map(|i| x & (1 << i) != 0).collect();
        gamma * p.evaluate(&bits)
    });
    for q in 0..3 {
        by_phase.apply_gate(&QuantumGate::H(q)).expect("h");
        by_phase
            .apply_gate(&QuantumGate::RZ(q, 2.0 * beta))
            .expect("rz");
        by_phase.apply_gate(&QuantumGate::H(q)).expect("h");
    }
    for (a, b) in by_gates
        .probabilities()
        .iter()
        .zip(by_phase.probabilities())
    {
        assert!((a - b).abs() < 1e-12);
    }
}

#[test]
#[allow(deprecated)]
fn context_free_solve_finds_optima_of_large_coefficient_qubos() {
    // Coefficients in thousands: the 0.1.6 annealer used a fixed
    // temperature of 100 → 0.01 with a deterministic accept-if-exp>0.5
    // rule, i.e. a greedy descent from a fixed state, and missed the
    // optimum of trials 1 and 2 (-18000 for -23000, -17000 for -19000).
    let mut source = SimRng::seed_from_u64(77);
    for trial in 0..20 {
        let n = 12;
        let mut terms = Vec::new();
        let mut problem = QuboProblem::new(n);
        for i in 0..n {
            for j in i..n {
                if source.gen_f64() < 0.4 {
                    let v = ((source.gen_range_u64(0, 11).unwrap_or(5) as f64) - 5.0) * 1000.0;
                    if v != 0.0 {
                        problem.add_coefficient(i, j, v);
                        terms.push(((i, j), v));
                    }
                }
            }
        }
        let expected = brute_min(&terms, n);
        let solution = QuantumAnnealingOptimizer::new(n, 1000).solve(&problem);
        assert_eq!(problem.evaluate(&solution), expected, "trial {trial}");
    }
}

#[test]
fn acceptance_follows_the_metropolis_rule() {
    // One variable, E = x, at the constant temperature T = 1. Flipping
    // 0 -> 1 costs 1 and is accepted with probability e^-1; 1 -> 0 always.
    // The stationary chain has P(x = 0) = 1 / (1 + e^-1), so the long-run
    // acceptance rate is 2e^-1 / (1 + e^-1) = 0.537882842739990.
    // (A deterministic exp > 0.5 rule never accepts the uphill move.)
    let mut p = QuboProblem::new(1);
    p.add_coefficient(0, 0, 1.0);
    let config = AnnealConfig {
        sweeps: 200_000,
        restarts: 1,
        initial_temperature: Some(1.0),
        final_temperature: Some(1.0),
    };
    let r = anneal(&p, &config, &mut SimRng::seed_from_u64(3)).expect("anneal");
    let rate = r.accepted_moves as f64 / r.proposed_moves as f64;
    // Standard error of a Markov-chain mean of this size is below 0.002.
    assert!((rate - 0.537_882_842_739_990).abs() < 0.01, "{rate}");
    assert_eq!(r.solution, vec![false]);
}
