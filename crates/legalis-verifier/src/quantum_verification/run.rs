//! The quantum verification run: every enabled path is executed, compared
//! with the exact classical decision, and reported with its reasons.
//!
//! For each statute the classical decider ([`can_apply`]) answers whether
//! some case exists in which the statute applies. Then, as configured:
//!
//! * **circuit verification**: a Grover search on the state-vector
//!   simulator ([`super::grover`]); its verdict must agree with the
//!   classical one;
//! * **annealing**: the statute's QUBO solved by simulated annealing
//!   ([`super::qubo`]); its verdict must agree as well;
//! * **quantum-resistant proofs**: the statute is signed with the supplied
//!   post-quantum signer ([`super::pq_proof`]) and the signature verified
//!   against the signer's public key;
//! * **hybrid verification**: both the classical decision and the Grover
//!   search are timed with the injected [`Stopwatch`] and compared.
//!
//! A path that could not run (no signer, a circuit above the qubit limit, an
//! undecided classical answer) is reported as "not checked" and the run
//! does not pass; disagreement or a failed signature is "failed". The
//! simulated paths run on a classical computer: their timings measure the
//! simulation, and no quantum speed-up is claimed.

use super::grover::{GroverRun, GroverSearch, SearchVerdict};
use super::qubo::{AnnealingCheck, anneal_statute};
use super::timing::{MonotonicStopwatch, Stopwatch, duration_ratio, mean, rounded_millis, timed};
use super::{
    ClassicalResult, HybridVerificationResult, PerformanceComparison, QuantumAdvantageType,
    QuantumAnnealer, QuantumConfig, QuantumResistantProof, QuantumResult,
    QuantumSupremacyBenchmark, QuantumVerificationResult,
};
use crate::checks::logic::{Decision, can_apply};
use crate::checks::walk::for_each_node;
use crate::error::VerifierError;
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::sim_rng::SimRng;
use legalis_crypto::sign::Signer;
use std::fmt;
use std::time::Duration;

/// The prefix of a finding for a check that ran and failed.
pub const FAILED_PREFIX: &str = "failed: ";

/// The prefix of a finding for a check that could not be carried out.
pub const NOT_CHECKED_PREFIX: &str = "not checked: ";

/// The default seed of the simulated measurements and annealing runs.
pub const DEFAULT_QUANTUM_SEED: u64 = 0x9a0e_5eed_0000_0001;

/// The time, signing key, randomness and measurement settings of a run.
#[derive(Clone)]
pub struct QuantumRunOptions<'a> {
    clock: &'a dyn Clock,
    stopwatch: &'a dyn Stopwatch,
    signer: Option<&'a dyn Signer>,
    seed: u64,
    search: GroverSearch,
    benchmark_repetitions: usize,
}

impl fmt::Debug for QuantumRunOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuantumRunOptions")
            .field("clock", &self.clock)
            .field("stopwatch", &self.stopwatch)
            .field("signer", &self.signer.map(|s| s.key_id().to_hex()))
            .field("seed", &self.seed)
            .field("search", &self.search)
            .field("benchmark_repetitions", &self.benchmark_repetitions)
            .finish()
    }
}

impl<'a> QuantumRunOptions<'a> {
    /// Options with the given time sources, no signer, the seed
    /// [`DEFAULT_QUANTUM_SEED`], the default [`GroverSearch`] and no
    /// benchmark.
    #[must_use]
    pub fn new(clock: &'a dyn Clock, stopwatch: &'a dyn Stopwatch) -> Self {
        Self {
            clock,
            stopwatch,
            signer: None,
            seed: DEFAULT_QUANTUM_SEED,
            search: GroverSearch::new(),
            benchmark_repetitions: 0,
        }
    }

    /// The post-quantum signer of the proofs.
    #[must_use]
    pub fn signer(mut self, signer: &'a dyn Signer) -> Self {
        self.signer = Some(signer);
        self
    }

    /// The seed of the simulated measurements and annealing runs.
    #[must_use]
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// The Grover search configuration (also the refinement limit of the
    /// annealing path).
    #[must_use]
    pub fn search(mut self, search: GroverSearch) -> Self {
        self.search = search;
        self
    }

    pub(crate) fn search_config(&self) -> GroverSearch {
        self.search.clone()
    }

    pub(crate) fn stopwatch_ref(&self) -> &'a dyn Stopwatch {
        self.stopwatch
    }

    /// Measure a benchmark with this many repetitions (0: none; otherwise
    /// at least 2, see [`QuantumSupremacyBenchmark::measure`]).
    #[must_use]
    pub fn benchmark_repetitions(mut self, repetitions: usize) -> Self {
        self.benchmark_repetitions = repetitions;
        self
    }
}

/// The two paths of a hybrid comparison, measured.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HybridMeasurement {
    /// The classical decision.
    pub classical: Decision,
    /// How long it took.
    pub classical_time: Duration,
    /// The simulated Grover search.
    pub search: Result<GroverRun, VerifierError>,
    /// How long it took.
    pub search_time: Duration,
}

/// The outcome of one statute in [`QuantumVerificationReport`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StatuteQuantumOutcome {
    /// The statute.
    pub statute_id: String,
    /// The classical decision: can the statute apply at all?
    pub classical: Decision,
    /// The Grover search, when circuit verification is enabled.
    pub search: Option<Result<GroverRun, VerifierError>>,
    /// The annealing check, when annealing is enabled and the statute has a
    /// condition.
    pub annealing: Option<Result<AnnealingCheck, VerifierError>>,
    /// The signed and verified proof, when proofs are enabled.
    pub proof: Option<Result<QuantumResistantProof, VerifierError>>,
    /// The hybrid comparison, when enabled.
    pub hybrid: Option<HybridMeasurement>,
    /// Failed and unchecked checks, each starting with [`FAILED_PREFIX`] or
    /// [`NOT_CHECKED_PREFIX`].
    pub findings: Vec<String>,
}

impl StatuteQuantumOutcome {
    /// Whether every enabled check ran and agreed.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.findings.is_empty()
    }
}

/// A benchmark with its measured runs.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MeasuredBenchmark {
    /// The summary in the 0.1.6 shape.
    pub benchmark: QuantumSupremacyBenchmark,
    /// Per repetition: the classical decisions of all statutes.
    pub classical_runs: Vec<Duration>,
    /// Per repetition: the simulated Grover searches of all statutes.
    pub simulated_runs: Vec<Duration>,
    /// Mean classical time divided by mean simulated time (1 for two zero
    /// means, infinite for a zero simulated mean only).
    pub speedup: f64,
}

/// The full outcome of [`super::QuantumVerifier::verify_statutes_with`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct QuantumVerificationReport {
    /// The summary in the 0.1.6 shape.
    pub result: QuantumVerificationResult,
    /// Per statute, in input order.
    pub statutes: Vec<StatuteQuantumOutcome>,
    /// The benchmark, when requested and measured.
    pub benchmark: Option<Result<MeasuredBenchmark, VerifierError>>,
}

fn verdict_name(verdict: &SearchVerdict) -> &'static str {
    match verdict {
        SearchVerdict::Witness { .. } => "an applicable case",
        SearchVerdict::NoneFound => "no applicable case",
        SearchVerdict::Undecided { .. } => "undecided",
    }
}

fn decision_name(decision: &Decision) -> &'static str {
    match decision {
        Decision::Yes { .. } => "an applicable case exists",
        Decision::No { .. } => "no applicable case exists",
        Decision::Undecided { .. } => "undecided",
    }
}

/// Whether a path's verdict agrees with the classical decision; `Err` with
/// the finding otherwise.
fn compare(path: &str, verdict: &SearchVerdict, classical: &Decision) -> Result<(), String> {
    match (verdict, classical) {
        (SearchVerdict::Undecided { reason }, _) => {
            Err(format!("{NOT_CHECKED_PREFIX}{path} undecided: {reason}"))
        }
        (_, Decision::Undecided { .. }) => Err(format!(
            "{NOT_CHECKED_PREFIX}{path}: no classical decision to compare with"
        )),
        (SearchVerdict::Witness { .. }, Decision::Yes { .. })
        | (SearchVerdict::NoneFound, Decision::No { .. }) => Ok(()),
        (v, c) => Err(format!(
            "{FAILED_PREFIX}{path} found {} but the classical decision is: {}",
            verdict_name(v),
            decision_name(c)
        )),
    }
}

fn error_finding(path: &str, err: &VerifierError) -> String {
    if err.is_not_configured() || err.is_unsupported() {
        format!("{NOT_CHECKED_PREFIX}{path}: {err}")
    } else {
        format!("{FAILED_PREFIX}{path}: {err}")
    }
}

/// The number of condition nodes of the statute's preconditions and
/// exceptions (the size of what the classical decider decides).
fn condition_size(statute: &Statute) -> usize {
    let mut count = 0usize;
    for_each_node(
        statute
            .preconditions
            .iter()
            .chain(statute.exceptions.iter().map(|e| &e.condition)),
        |_| count += 1,
    );
    count
}

/// Times the classical decision and the Grover search for `statute`.
pub(crate) fn measure_hybrid(
    statute: &Statute,
    search: &GroverSearch,
    stopwatch: &dyn Stopwatch,
    rng: &mut SimRng,
) -> HybridMeasurement {
    let (classical, classical_time) = timed(stopwatch, || can_apply(statute));
    let (search, search_time) = timed(stopwatch, || search.search_statute(statute, rng));
    HybridMeasurement {
        classical,
        classical_time,
        search,
        search_time,
    }
}

/// The 0.1.6-shaped hybrid result of a measurement.
pub(crate) fn hybrid_result(
    statute: &Statute,
    config: &QuantumConfig,
    measurement: &HybridMeasurement,
) -> HybridVerificationResult {
    let classical_result = ClassicalResult {
        passed: measurement.classical.is_yes(),
        time_ms: rounded_millis(measurement.classical_time),
        num_operations: condition_size(statute),
    };
    let (quantum_passed, num_qubits, circuit_depth) = match &measurement.search {
        Ok(run) => (run.verdict.is_witness(), run.qubits, run.circuit.depth()),
        Err(_) => (false, 0, 0),
    };
    let quantum_result = QuantumResult {
        passed: quantum_passed,
        time_ms: rounded_millis(measurement.search_time),
        num_qubits,
        circuit_depth,
    };
    let accuracy_match = match &measurement.search {
        Ok(run) => compare("search", &run.verdict, &measurement.classical).is_ok(),
        Err(_) => false,
    };
    let speedup_factor = duration_ratio(measurement.classical_time, measurement.search_time);
    let resource_efficiency = if classical_result.num_operations == 0 {
        0.0
    } else {
        num_qubits as f64 / classical_result.num_operations as f64
    };
    let recommendation = if accuracy_match {
        "Both paths agree; the quantum path ran on a classical state-vector simulator (no quantum speed-up)".to_string()
    } else {
        "The paths do not agree or one of them could not decide: rely on the classical decision"
            .to_string()
    };
    HybridVerificationResult {
        classical_result,
        quantum_result,
        strategy: config.hybrid_strategy,
        performance: PerformanceComparison {
            speedup_factor,
            resource_efficiency,
            accuracy_match,
            recommendation,
        },
    }
}

impl QuantumSupremacyBenchmark {
    /// Measures, `repetitions` times, the classical decision of every
    /// statute and the simulated Grover search of every statute, each with
    /// `stopwatch`. The summary holds the mean times in whole milliseconds
    /// (rounded); `advantage_type` is always
    /// [`QuantumAdvantageType::None`], because a simulation on a classical
    /// computer achieves no quantum advantage; `confidence` is the share of
    /// repetitions in which the same path was faster as on average (equal
    /// times count as a third outcome).
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for fewer than two repetitions or no
    /// statutes; as for [`GroverSearch::search_statute`].
    pub fn measure(
        statutes: &[Statute],
        repetitions: usize,
        search: &GroverSearch,
        stopwatch: &dyn Stopwatch,
        rng: &mut SimRng,
    ) -> Result<MeasuredBenchmark, VerifierError> {
        if repetitions < 2 {
            return Err(VerifierError::invalid_input(
                "a benchmark needs at least two repetitions",
            ));
        }
        if statutes.is_empty() {
            return Err(VerifierError::invalid_input("no statutes to benchmark"));
        }
        let mut classical_runs = Vec::with_capacity(repetitions);
        let mut simulated_runs = Vec::with_capacity(repetitions);
        for _ in 0..repetitions {
            let (_, classical) = timed(stopwatch, || {
                for statute in statutes {
                    let _ = can_apply(statute);
                }
            });
            let (searched, simulated) = timed(stopwatch, || {
                statutes
                    .iter()
                    .try_for_each(|statute| search.search_statute(statute, rng).map(|_| ()))
            });
            searched?;
            classical_runs.push(classical);
            simulated_runs.push(simulated);
        }
        let mean_classical = mean(&classical_runs);
        let mean_simulated = mean(&simulated_runs);
        let overall = mean_classical.cmp(&mean_simulated);
        let agreeing = classical_runs
            .iter()
            .zip(&simulated_runs)
            .filter(|(c, s)| c.cmp(s) == overall)
            .count();
        Ok(MeasuredBenchmark {
            benchmark: QuantumSupremacyBenchmark {
                problem_size: statutes.len(),
                classical_time_estimate_ms: rounded_millis(mean_classical),
                quantum_time_ms: rounded_millis(mean_simulated),
                advantage_type: QuantumAdvantageType::None,
                confidence: agreeing as f64 / repetitions as f64,
            },
            speedup: duration_ratio(mean_classical, mean_simulated),
            classical_runs,
            simulated_runs,
        })
    }
}

/// Runs every enabled path for every statute (see the module
/// documentation).
pub(crate) fn run(
    config: &QuantumConfig,
    statutes: &[Statute],
    options: &QuantumRunOptions<'_>,
) -> QuantumVerificationReport {
    let mut rng = SimRng::seed_from_u64(options.seed);
    let annealer = QuantumAnnealer::new(config.annealing_config.clone());
    let mut result = QuantumVerificationResult {
        passed: true,
        total_qubits_used: 0,
        circuits: Vec::new(),
        proofs: Vec::new(),
        annealing_results: Vec::new(),
        hybrid_results: Vec::new(),
        benchmarks: Vec::new(),
        recommendations: Vec::new(),
    };
    let mut outcomes = Vec::with_capacity(statutes.len());
    for statute in statutes {
        let mut findings = Vec::new();
        let classical = can_apply(statute);
        match &classical {
            Decision::No { .. } => findings.push(format!(
                "{FAILED_PREFIX}the statute can never apply (classical decision)"
            )),
            Decision::Undecided { reason } => findings.push(format!(
                "{NOT_CHECKED_PREFIX}classical decision undecided: {reason}"
            )),
            Decision::Yes { .. } => {}
        }

        let search = config.enable_circuit_verification.then(|| {
            let mut fork = rng.fork();
            let outcome = options.search.search_statute(statute, &mut fork);
            match &outcome {
                Ok(run) => {
                    result.total_qubits_used += run.qubits;
                    result.circuits.push(run.circuit.clone());
                    if let Err(f) = compare("simulated Grover search", &run.verdict, &classical) {
                        findings.push(f);
                    }
                }
                Err(err) => findings.push(error_finding("simulated Grover search", err)),
            }
            outcome
        });

        let has_condition = !statute.preconditions.is_empty() || !statute.exceptions.is_empty();
        let annealing = (config.enable_quantum_annealing && has_condition).then(|| {
            let mut fork = rng.fork();
            let outcome = anneal_statute(
                statute,
                &annealer,
                options.search.max_refinements(),
                &mut fork,
            );
            match &outcome {
                Ok(check) => {
                    result.annealing_results.push(check.result.clone());
                    if let Err(f) = compare("simulated annealing", &check.verdict, &classical) {
                        findings.push(f);
                    }
                }
                Err(err) => findings.push(error_finding("simulated annealing", err)),
            }
            outcome
        });

        let proof = config.enable_quantum_resistant_proofs.then(|| {
            let outcome = match options.signer {
                None => Err(VerifierError::not_configured(
                    "a post-quantum signing key (QuantumRunOptions::signer)",
                )),
                Some(signer) => QuantumResistantProof::try_sign(
                    statute,
                    config.pq_algorithm,
                    signer,
                    options.clock,
                )
                .and_then(|proof| {
                    let key = signer.public_key()?;
                    proof.verify_with_key(statute, &key)?;
                    Ok(proof)
                }),
            };
            match &outcome {
                Ok(proof) => result.proofs.push(proof.clone()),
                Err(err) => findings.push(error_finding("quantum-resistant proof", err)),
            }
            outcome
        });

        let hybrid = config.enable_hybrid_verification.then(|| {
            let mut fork = rng.fork();
            let measurement =
                measure_hybrid(statute, &options.search, options.stopwatch, &mut fork);
            let hybrid = hybrid_result(statute, config, &measurement);
            match &measurement.search {
                Ok(run) => {
                    if let Err(f) = compare(
                        "hybrid simulated path",
                        &run.verdict,
                        &measurement.classical,
                    ) {
                        findings.push(f);
                    }
                }
                Err(err) => findings.push(error_finding("hybrid simulated path", err)),
            }
            result.hybrid_results.push(hybrid);
            measurement
        });

        for f in &findings {
            result.recommendations.push(format!("{}: {f}", statute.id));
        }
        if !findings.is_empty() {
            result.passed = false;
        }
        outcomes.push(StatuteQuantumOutcome {
            statute_id: statute.id.clone(),
            classical,
            search,
            annealing,
            proof,
            hybrid,
            findings,
        });
    }

    if !result.proofs.is_empty() {
        result.recommendations.push(format!(
            "{} of {} statutes signed with {:?} and verified",
            result.proofs.len(),
            statutes.len(),
            config.pq_algorithm
        ));
    }

    let benchmark = (options.benchmark_repetitions > 0 && !statutes.is_empty()).then(|| {
        let measured = QuantumSupremacyBenchmark::measure(
            statutes,
            options.benchmark_repetitions,
            &options.search,
            options.stopwatch,
            &mut rng,
        );
        match &measured {
            Ok(m) => result.benchmarks.push(m.benchmark.clone()),
            Err(err) => result
                .recommendations
                .push(format!("benchmark not measured: {err}")),
        }
        measured
    });

    QuantumVerificationReport {
        result,
        statutes: outcomes,
        benchmark,
    }
}

/// The options of the 0.1.6 entry points: system clock, monotonic
/// stopwatch, no signer, default seed.
pub(crate) fn legacy_run(
    config: &QuantumConfig,
    statutes: &[Statute],
) -> QuantumVerificationReport {
    let clock = SystemClock;
    let stopwatch = MonotonicStopwatch::new();
    run(
        config,
        statutes,
        &QuantumRunOptions::new(&clock, &stopwatch),
    )
}
