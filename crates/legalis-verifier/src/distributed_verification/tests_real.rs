//! Tests of the distributed coordinator with scripted workers: retries,
//! timeouts, redundancy, caching, assignment strategies and the checks over
//! the whole set.

use super::*;
use chrono::{TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};

type Behaviour = Box<
    dyn Fn(&str, &Statute, usize, usize) -> Result<VerificationResult, WorkerFailure>
        + Send
        + Sync
        + std::panic::UnwindSafe
        + std::panic::RefUnwindSafe,
>;

/// Calls are counted; the behaviour decides each answer from the worker id,
/// the statute, the attempt number and the global call number.
struct Scripted {
    calls: AtomicUsize,
    behaviour: Behaviour,
}

impl Scripted {
    fn new(behaviour: Behaviour) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            behaviour,
        })
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl VerificationWorker for Scripted {
    fn verify(
        &self,
        worker_id: &str,
        statute: &Statute,
        attempt: usize,
    ) -> Result<VerificationResult, WorkerFailure> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        (self.behaviour)(worker_id, statute, attempt, n)
    }
}

fn statute(id: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Obligation, id))
}

fn config(workers: usize, strategy: LoadBalancingStrategy) -> DistributedConfig {
    DistributedConfig {
        worker_count: workers,
        load_balancing_strategy: strategy,
        enable_fault_tolerance: false,
        redundancy_factor: 1,
        worker_timeout_ms: 0,
        enable_caching: false,
        max_retries: 0,
    }
}

fn coordinator(config: DistributedConfig, worker: Arc<Scripted>) -> DistributedCoordinator {
    DistributedCoordinator::new(config).with_worker(worker)
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<DistributedCoordinator>();
    check::<DistributedVerificationResult>();
    check::<LocalWorker>();
    check::<WorkerFailure>();
    check::<VerificationTask>();
}

// ------------------------------------------------------ the whole-set checks

/// 0.1.6 verified every statute alone, so a contradiction between two
/// statutes, a cycle of references or a duplicate id never showed.
#[test]
fn findings_between_statutes_are_not_lost() {
    let grant = Statute::new("a", "a", Effect::new(EffectType::Grant, "Voting"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let mut revoke = Statute::new("b", "b", Effect::new(EffectType::Revoke, "Voting"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
    revoke.discretion_logic = Some("a hearing decides".to_string());
    let mut coordinator = DistributedCoordinator::new(DistributedConfig::default());
    let result = coordinator.verify_distributed(&[grant, revoke]);
    // Each is fine alone.
    assert_eq!(
        result.results["a"].errors.len(),
        0,
        "{:?}",
        result.results["a"]
    );
    assert_eq!(
        result.results["b"].errors.len(),
        0,
        "{:?}",
        result.results["b"]
    );
    assert_eq!(result.successful_verifications, 2);
    assert_eq!(result.failed_verifications, 0);
    let cross = result
        .cross_statute_result()
        .expect("the whole-set pass ran");
    assert!(
        cross
            .errors
            .iter()
            .any(|e| matches!(e, VerificationError::LogicalContradiction { .. })),
        "{cross:?}"
    );
    assert!(!result.all_passed());
}

#[test]
fn a_cycle_of_references_is_found_across_workers() {
    let a = Statute::new("a", "a", Effect::new(EffectType::Grant, "x")).with_precondition(
        Condition::Custom {
            description: "statute:b".to_string(),
        },
    );
    let b = Statute::new("b", "b", Effect::new(EffectType::Grant, "y")).with_precondition(
        Condition::Custom {
            description: "statute:a".to_string(),
        },
    );
    let mut coordinator = DistributedCoordinator::new(DistributedConfig::default());
    let result = coordinator.verify_distributed(&[a, b]);
    let cross = result.cross_statute_result().expect("ran");
    assert!(
        cross
            .errors
            .iter()
            .any(|e| matches!(e, VerificationError::CircularReference { .. })),
        "{cross:?}"
    );
}

/// 0.1.6 inserted into a map by id, so the second of two statutes with one
/// id replaced the first.
#[test]
fn duplicate_ids_are_reported_and_never_overwrite() {
    let seen = Scripted::new(Box::new(|_, s, _, _| {
        // A statute is distinguished by its title here.
        Ok(if s.title == "second" {
            VerificationResult::pass().with_warning("the second one")
        } else {
            VerificationResult::pass()
        })
    }));
    let mut first = statute("x");
    first.title = "first".to_string();
    let mut second = statute("x");
    second.title = "second".to_string();
    let mut c = coordinator(
        config(2, LoadBalancingStrategy::RoundRobin),
        Arc::clone(&seen),
    );
    let result = c.verify_distributed(&[first, second, statute("x#2")]);
    assert_eq!(seen.calls(), 3);
    assert_eq!(result.total_statutes, 3);
    // Three distinct keys: the real "x#2" keeps its key.
    assert!(result.results["x"].warnings.is_empty());
    assert_eq!(result.results["x#3"].warnings, ["the second one"]);
    assert!(result.results.contains_key("x#2"));
    let cross = result.cross_statute_result().expect("ran");
    assert!(
        cross
            .errors
            .iter()
            .any(|e| e.to_string().contains("occurs 2 times"))
    );
    assert!(!result.all_passed());
}

// ----------------------------------------------------- retries and timeouts

#[test]
fn transient_failures_are_retried_up_to_the_limit() {
    let flaky = Scripted::new(Box::new(|_, _, attempt, _| {
        if attempt < 2 {
            Err(WorkerFailure::transient("connection lost"))
        } else {
            Ok(VerificationResult::pass())
        }
    }));
    let mut cfg = config(1, LoadBalancingStrategy::RoundRobin);
    cfg.max_retries = 3;
    let mut c = coordinator(cfg, Arc::clone(&flaky));
    let (result, tasks) = c.verify_distributed_with_tasks(&[statute("s")]);
    assert_eq!(flaky.calls(), 3);
    assert_eq!(tasks[0].retry_count, 2);
    assert_eq!(tasks[0].status, TaskStatus::Completed);
    assert_eq!(result.retried_tasks, ["task-0"]);
    assert_eq!(result.successful_verifications, 1);

    // One retry is not enough for a worker that needs two.
    let mut cfg = config(1, LoadBalancingStrategy::RoundRobin);
    cfg.max_retries = 1;
    let flaky = Scripted::new(Box::new(|_, _, attempt, _| {
        if attempt < 2 {
            Err(WorkerFailure::transient("connection lost"))
        } else {
            Ok(VerificationResult::pass())
        }
    }));
    let mut c = coordinator(cfg, Arc::clone(&flaky));
    let (result, tasks) = c.verify_distributed_with_tasks(&[statute("s")]);
    assert_eq!(flaky.calls(), 2);
    assert_eq!(tasks[0].status, TaskStatus::Failed);
    assert_eq!(result.failed_verifications, 1);
    let failed = &result.results["s"];
    assert!(!failed.passed);
    assert!(crate::checks::outcome::is_unchecked(&failed.errors[0]));
    assert!(failed.errors[0].to_string().contains("connection lost"));
    assert_eq!(c.get_worker_stats()[0].failed_tasks, 1);
}

#[test]
fn a_fatal_failure_is_not_retried() {
    let fatal = Scripted::new(Box::new(|_, _, _, _| {
        Err(WorkerFailure::fatal("unsupported"))
    }));
    let mut cfg = config(1, LoadBalancingStrategy::RoundRobin);
    cfg.max_retries = 5;
    let mut c = coordinator(cfg, Arc::clone(&fatal));
    let result = c.verify_distributed(&[statute("s")]);
    assert_eq!(fatal.calls(), 1);
    assert_eq!(result.failed_verifications, 1);
    assert!(result.retried_tasks.is_empty());
}

#[test]
fn a_panicking_worker_is_a_transient_failure() {
    let panicky = Scripted::new(Box::new(|_, _, attempt, _| {
        if attempt == 0 {
            std::panic::resume_unwind(Box::new("worker crashed"));
        }
        Ok(VerificationResult::pass())
    }));
    let mut cfg = config(1, LoadBalancingStrategy::RoundRobin);
    cfg.max_retries = 1;
    let mut c = coordinator(cfg, Arc::clone(&panicky));
    let result = c.verify_distributed(&[statute("s")]);
    assert_eq!(result.successful_verifications, 1);
    assert_eq!(result.retried_tasks.len(), 1);
}

/// A worker that never answers: it blocks on a channel until the test ends.
#[test]
fn a_worker_that_does_not_answer_in_time_is_abandoned() {
    let (release, wait): (Sender<()>, Receiver<()>) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let hung = Scripted::new(Box::new(move |_, _, _, _| {
        // Returns when the sender is dropped.
        if let Ok(guard) = wait.lock() {
            let _ = guard.recv();
        }
        Ok(VerificationResult::pass())
    }));
    let mut cfg = config(1, LoadBalancingStrategy::RoundRobin);
    cfg.worker_timeout_ms = 30;
    cfg.max_retries = 1;
    let mut c = coordinator(cfg, Arc::clone(&hung));
    let (result, tasks) = c.verify_distributed_with_tasks(&[statute("s")]);
    drop(release);
    assert_eq!(tasks[0].status, TaskStatus::Failed);
    assert_eq!(tasks[0].retry_count, 1);
    assert_eq!(result.failed_verifications, 1);
    assert!(
        result.results["s"].errors[0]
            .to_string()
            .contains("no answer within 30 ms")
    );
}

// ------------------------------------------------------------- redundancy

fn only_worker_one_answers() -> Arc<Scripted> {
    Scripted::new(Box::new(|worker, _, _, _| {
        if worker == "worker-0" {
            Err(WorkerFailure::fatal("down"))
        } else {
            Ok(VerificationResult::pass())
        }
    }))
}

#[test]
fn one_surviving_replica_is_enough() {
    let mut cfg = config(2, LoadBalancingStrategy::RoundRobin);
    cfg.enable_fault_tolerance = true;
    cfg.redundancy_factor = 2;
    let w = only_worker_one_answers();
    let mut c = coordinator(cfg.clone(), Arc::clone(&w));
    let result = c.verify_distributed(&[statute("s")]);
    assert_eq!(w.calls(), 2);
    assert_eq!(result.successful_verifications, 1);
    let stats = c.get_worker_stats();
    assert_eq!(stats[0].failed_tasks, 1);
    assert_eq!(stats[1].completed_tasks, 1);
    assert_eq!(stats[0].status, WorkerStatus::Failed);

    // Without redundancy the statute sits on the failed worker.
    cfg.redundancy_factor = 1;
    let mut c = coordinator(cfg, only_worker_one_answers());
    assert_eq!(
        c.verify_distributed(&[statute("s")]).failed_verifications,
        1
    );
}

#[test]
fn replicas_that_disagree_do_not_pass() {
    let mut cfg = config(2, LoadBalancingStrategy::RoundRobin);
    cfg.enable_fault_tolerance = true;
    cfg.redundancy_factor = 2;
    let split = Scripted::new(Box::new(|worker, _, _, _| {
        Ok(if worker == "worker-0" {
            VerificationResult::pass()
        } else {
            VerificationResult::pass().with_warning("seen only here")
        })
    }));
    let mut c = coordinator(cfg, split);
    let result = c.verify_distributed(&[statute("s")]);
    let r = &result.results["s"];
    assert!(!r.passed);
    assert!(r.errors[0].to_string().contains("answered differently"));
}

#[test]
fn redundancy_never_exceeds_the_worker_count() {
    let mut cfg = config(2, LoadBalancingStrategy::RoundRobin);
    cfg.enable_fault_tolerance = true;
    cfg.redundancy_factor = 9;
    let w = Scripted::new(Box::new(|_, _, _, _| Ok(VerificationResult::pass())));
    let mut c = coordinator(cfg, Arc::clone(&w));
    c.verify_distributed(&[statute("s"), statute("t")]);
    assert_eq!(w.calls(), 4);
}

// ----------------------------------------------------------------- caching

#[test]
fn cached_statutes_skip_the_workers() {
    let w = Scripted::new(Box::new(|_, _, _, _| Ok(VerificationResult::pass())));
    let mut cfg = config(2, LoadBalancingStrategy::RoundRobin);
    cfg.enable_caching = true;
    let mut c = coordinator(cfg, Arc::clone(&w));
    let statutes = [statute("a"), statute("b")];
    c.verify_distributed(&statutes);
    assert_eq!(w.calls(), 2);
    assert_eq!(c.cache_hits(), 0);
    let (result, tasks) = c.verify_distributed_with_tasks(&statutes);
    assert_eq!(w.calls(), 2);
    assert_eq!(c.cache_hits(), 2);
    assert_eq!(tasks[0].worker_id, "cache");
    assert_eq!(result.successful_verifications, 2);
    // A changed statute is not served from the cache.
    let mut changed = statute("a");
    changed.title = "new title".to_string();
    c.verify_distributed(&[changed, statute("b")]);
    assert_eq!(w.calls(), 3);
    c.clear_cache();
    c.verify_distributed(&statutes);
    assert_eq!(w.calls(), 5);
}

#[test]
fn nothing_is_cached_when_caching_is_off_or_the_job_failed() {
    let w = Scripted::new(Box::new(|_, _, _, _| Ok(VerificationResult::pass())));
    let mut c = coordinator(config(1, LoadBalancingStrategy::RoundRobin), Arc::clone(&w));
    c.verify_distributed(&[statute("a")]);
    c.verify_distributed(&[statute("a")]);
    assert_eq!(w.calls(), 2);

    let down = Scripted::new(Box::new(|_, _, _, _| Err(WorkerFailure::fatal("down"))));
    let mut cfg = config(1, LoadBalancingStrategy::RoundRobin);
    cfg.enable_caching = true;
    let mut c = coordinator(cfg, Arc::clone(&down));
    c.verify_distributed(&[statute("a")]);
    c.verify_distributed(&[statute("a")]);
    assert_eq!(down.calls(), 2);
}

// -------------------------------------------------------------- assignment

fn ok_worker() -> Arc<Scripted> {
    Scripted::new(Box::new(|_, _, _, _| Ok(VerificationResult::pass())))
}

fn workers_of(tasks: &[VerificationTask]) -> Vec<&str> {
    tasks.iter().map(|t| t.worker_id.as_str()).collect()
}

#[test]
fn round_robin_and_least_loaded_balance_the_jobs() {
    let statutes: Vec<Statute> = (0..5).map(|i| statute(&format!("s{i}"))).collect();
    let mut c = coordinator(config(2, LoadBalancingStrategy::RoundRobin), ok_worker());
    let (_, tasks) = c.verify_distributed_with_tasks(&statutes);
    assert_eq!(
        workers_of(&tasks),
        ["worker-0", "worker-1", "worker-0", "worker-1", "worker-0"]
    );
    let mut c = coordinator(config(2, LoadBalancingStrategy::LeastLoaded), ok_worker());
    let (_, tasks) = c.verify_distributed_with_tasks(&statutes);
    // 0.1.6 compared load = (assigned - completed) / assigned, which is 1
    // for every worker that has any job, and so sent all of them to
    // worker-0 after the first round.
    assert_eq!(
        workers_of(&tasks),
        ["worker-0", "worker-1", "worker-0", "worker-1", "worker-0"]
    );
    let stats = c.get_worker_stats();
    assert_eq!((stats[0].assigned_tasks, stats[1].assigned_tasks), (3, 2));
}

#[test]
fn complexity_weighted_is_longest_processing_time_first() {
    // Weights 1 + condition nodes: 2, 6, 2, 2.
    let heavy = (0..5).fold(statute("s1"), |s, i| {
        s.with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 10 + i))
    });
    let light =
        |id: &str| statute(id).with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let statutes = [light("s0"), heavy, light("s2"), light("s3")];
    let mut c = coordinator(
        config(2, LoadBalancingStrategy::ComplexityWeighted),
        ok_worker(),
    );
    let (_, tasks) = c.verify_distributed_with_tasks(&statutes);
    // The heavy statute alone on worker-0 (6); the three light ones (2+2+2)
    // together on worker-1. Round robin would give worker-0 two of them
    // and worker-1 the heavy one.
    assert_eq!(
        workers_of(&tasks),
        ["worker-1", "worker-0", "worker-1", "worker-1"]
    );
}

#[test]
fn random_assignment_follows_the_seed() {
    let statutes: Vec<Statute> = (0..40).map(|i| statute(&format!("s{i}"))).collect();
    let run = |seed: u64| {
        let mut c =
            coordinator(config(4, LoadBalancingStrategy::Random), ok_worker()).with_seed(seed);
        let (_, tasks) = c.verify_distributed_with_tasks(&statutes);
        tasks
            .iter()
            .map(|t| t.worker_id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8));
    let distinct: HashSet<String> = run(7).into_iter().collect();
    assert!(distinct.len() > 1);
}

#[test]
fn at_least_one_worker_exists() {
    let mut c = coordinator(config(0, LoadBalancingStrategy::RoundRobin), ok_worker());
    let result = c.verify_distributed(&[statute("s")]);
    assert_eq!(result.worker_count, 1);
    assert_eq!(result.successful_verifications, 1);
}

// ----------------------------------------------------------- clock, report

#[test]
fn timestamps_and_the_report_come_from_the_injected_clock() {
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 5, 6, 7, 8, 9)
            .single()
            .expect("valid"),
    ));
    let mut c = coordinator(config(1, LoadBalancingStrategy::RoundRobin), ok_worker())
        .with_clock(clock.clone());
    let (result, tasks) = c.verify_distributed_with_tasks(&[statute("s")]);
    assert_eq!(tasks[0].created_at, "2026-05-06T07:08:09+00:00");
    assert_eq!(
        tasks[0].completed_at.as_deref(),
        Some("2026-05-06T07:08:09+00:00")
    );
    let report = distributed_verification_report_at(&result, clock.as_ref());
    assert!(report.contains("Generated: 2026-05-06T07:08:09+00:00"));
}

/// The real local worker end to end.
#[test]
fn the_local_worker_verifies_statutes() {
    let dead = Statute::new("dead", "dead", Effect::new(EffectType::Grant, "x")).with_precondition(
        Condition::And(
            Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 30)),
            Box::new(Condition::age(ComparisonOp::LessThan, 20)),
        ),
    );
    let mut c = DistributedCoordinator::new(DistributedConfig::default());
    let result = c.verify_distributed(&[statute("fine"), dead]);
    // A clean set has no whole-set entry.
    assert!(result.cross_statute_result().is_none());
    assert_eq!(result.successful_verifications, 1);
    assert_eq!(result.failed_verifications, 1);
    assert!(!result.results["dead"].passed);
    assert!(result.results["fine"].passed);
}
