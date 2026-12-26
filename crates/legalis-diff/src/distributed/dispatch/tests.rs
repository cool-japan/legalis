use super::super::{DiffWorker, DistributedCoordinator, LOCAL_NODE};
use super::*;
use legalis_core::transport::hub::{HubEndpoint, HubLimits, InProcessHub};
use legalis_core::{Effect, EffectType, Statute};
use proptest::prelude::*;

const COORDINATOR: &str = "coordinator";

fn name(name: &str) -> PeerId {
    PeerId::new(name).expect("name")
}

fn node(id: &str, places: usize) -> NodeConfig {
    NodeConfig {
        node_id: id.to_string(),
        address: "unused:1".to_string(),
        max_concurrent_tasks: places,
        capacity: 1,
    }
}

fn law(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

fn task(id: usize) -> DiffTask {
    let law_id = format!("law-{id}");
    DiffTask {
        task_id: id.to_string(),
        old_statute: law(&law_id, "Old"),
        new_statute: law(&law_id, "New"),
        priority: 0,
    }
}

fn hub() -> InProcessHub {
    InProcessHub::new(HubLimits::default())
}

fn worker(hub: &InProcessHub, id: &str) -> DiffWorker {
    let endpoint = hub.join(name(id)).expect("joined");
    DiffWorker::spawn(Arc::new(endpoint), [name(COORDINATOR)], 2).expect("started")
}

fn quick() -> DispatchOptions {
    DispatchOptions {
        task_timeout: Duration::from_secs(2),
        ..DispatchOptions::default()
    }
}

fn coordinator(
    hub: &InProcessHub,
    nodes: &[(&str, usize)],
    options: DispatchOptions,
) -> DistributedCoordinator {
    let nodes = nodes.iter().map(|(id, places)| node(id, *places)).collect();
    let endpoint = hub.join(name(COORDINATOR)).expect("joined");
    DistributedCoordinator::connected(nodes, Arc::new(endpoint), options).expect("connected")
}

/// A node that answers each message with what `answer` makes of the request
/// id, and says how many messages it had at a time at most.
fn fake_node(
    endpoint: HubEndpoint,
    messages: usize,
    answer: impl Fn(String) -> Vec<Vec<u8>> + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for _ in 0..messages {
            let Ok(envelope) = endpoint.recv_timeout(Duration::from_secs(20)) else {
                return;
            };
            let request = super::super::wire::request_of(envelope.payload()).expect("request");
            for payload in answer(request) {
                let _ = endpoint.send(envelope.claimed_sender(), &payload);
            }
        }
    })
}

#[test]
fn every_node_gets_tasks_and_credit_for_its_own() {
    let hub = hub();
    let workers = [worker(&hub, "a"), worker(&hub, "b")];
    let coordinator = coordinator(&hub, &[("a", 2), ("b", 2)], DispatchOptions::default());
    coordinator.submit_batch((0..40).map(task).collect());
    coordinator.process_on_nodes().expect("computed");
    let stats = coordinator.get_statistics();
    assert_eq!((stats.completed_tasks, stats.pending_tasks), (40, 0));
    for (worker, id) in workers.iter().zip(["a", "b"]) {
        assert!(worker.computed() > 0);
        assert_eq!(stats.tasks_per_node[id] as u64, worker.computed());
    }
    for id in 0..40 {
        let result = coordinator.get_result(&id.to_string()).expect("result");
        assert_eq!(result.diff.statute_id, format!("law-{id}"));
        assert_eq!(result.diff.changes.len(), 1);
    }
}

#[test]
fn a_batch_over_nodes_keeps_its_order() {
    let hub = hub();
    let _workers = [worker(&hub, "a"), worker(&hub, "b")];
    let coordinator = coordinator(&hub, &[("a", 3), ("b", 3)], DispatchOptions::default());
    let pairs: Vec<_> = (0..100)
        .map(task)
        .map(|task| (task.old_statute, task.new_statute))
        .collect();
    let diffs = coordinator.process_batch(&pairs, 0).expect("computed");
    for (diff, (old, _)) in diffs.iter().zip(&pairs) {
        assert_eq!(diff.statute_id, old.id);
    }
    assert!(
        !coordinator
            .get_statistics()
            .tasks_per_node
            .contains_key(LOCAL_NODE)
    );
}

#[test]
fn another_node_takes_over() {
    let hub = hub();
    let _worker = worker(&hub, "good");
    // "gone" does not exist, and "silent" never answers.
    let _silent = hub.join(name("silent")).expect("joined");
    let nodes = [("gone", 2), ("silent", 2), ("good", 2)];
    let coordinator = coordinator(&hub, &nodes, quick());
    coordinator.submit_batch((0..12).map(task).collect());
    coordinator.process_all().expect("computed by the good one");
    let per_node = coordinator.get_statistics().tasks_per_node;
    assert_eq!(per_node, HashMap::from([("good".to_string(), 12)]));
}

#[test]
fn without_a_node_the_tasks_stay() {
    let hub = hub();
    let coordinator = coordinator(&hub, &[("late", 2)], quick());
    coordinator.submit_batch((0..3).map(task).collect());
    let error = coordinator.process_all().expect_err("nobody is there");
    assert!(error.to_string().contains("late"), "{error}");
    assert_eq!(
        (coordinator.pending_tasks(), coordinator.completed_tasks()),
        (3, 0)
    );
    let _worker = worker(&hub, "late");
    coordinator.process_all().expect("computed now");
    assert_eq!(
        (coordinator.pending_tasks(), coordinator.completed_tasks()),
        (0, 3)
    );
}

#[test]
fn the_fallback_says_that_it_is_one() {
    let hub = hub();
    let options = DispatchOptions {
        local_fallback: true,
        ..quick()
    };
    let coordinator = coordinator(&hub, &[("gone", 1)], options);
    coordinator.submit_task(task(1));
    assert!(coordinator.process_on_nodes().is_err());
    coordinator.process_all().expect("computed here");
    assert_eq!(
        coordinator.get_result("1").expect("result").node_id,
        LOCAL_NODE
    );
}

#[test]
fn a_task_that_nobody_can_compute_is_not_tried_again() {
    let hub = hub();
    let _worker = worker(&hub, "a");
    let coordinator = coordinator(&hub, &[("a", 1)], DispatchOptions::default());
    let mut mixed = task(1);
    mixed.new_statute.id = "other".to_string();
    // JSON has no infinity, so the worker cannot read this one.
    let mut unreadable = task(2);
    unreadable.new_statute =
        unreadable
            .new_statute
            .with_precondition(legalis_core::Condition::Calculation {
                formula: "x".into(),
                operator: legalis_core::ComparisonOp::Equal,
                value: f64::INFINITY,
            });
    coordinator.submit_batch(vec![mixed, unreadable, task(3)]);
    assert!(matches!(
        coordinator.process_all(),
        Err(DiffError::IdMismatch(..))
    ));
    assert_eq!(
        (coordinator.pending_tasks(), coordinator.completed_tasks()),
        (0, 1)
    );
}

#[test]
fn a_node_never_has_more_than_its_places() {
    let hub = hub();
    let endpoint = hub.join(name("slow")).expect("joined");
    let node = std::thread::spawn(move || {
        let mut most = 0;
        let mut held = Vec::new();
        for _ in 0..9 {
            // Holds what it has until nothing more comes.
            while let Ok(envelope) = endpoint.recv_timeout(Duration::from_millis(100)) {
                held.push(envelope);
                most = most.max(held.len());
            }
            let Some(envelope) = held.pop() else { break };
            let request = super::super::wire::request_of(envelope.payload()).expect("request");
            let refused = Computed::Refused {
                reason: "enough seen".to_string(),
            };
            let answer = Answer::encode(request, refused).expect("json");
            endpoint
                .send(envelope.claimed_sender(), &answer)
                .expect("sent");
        }
        most
    });
    let coordinator = coordinator(&hub, &[("slow", 3)], DispatchOptions::default());
    coordinator.submit_batch((0..9).map(task).collect());
    assert!(coordinator.process_all().is_err());
    assert_eq!(node.join().expect("no panic"), 3);
}

#[test]
fn a_busy_node_is_asked_again() {
    let hub = hub();
    let turns = std::sync::atomic::AtomicUsize::new(0);
    let endpoint = hub.join(name("busy")).expect("joined");
    let node = fake_node(endpoint, 3, move |request| {
        let turn = turns.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let outcome = if turn < 2 {
            Computed::Busy
        } else {
            // It takes the time it claims.
            std::thread::sleep(Duration::from_millis(10));
            Computed::Diff {
                diff: Box::new(
                    crate::diff(&law("law-1", "Old"), &law("law-1", "New")).expect("diff"),
                ),
                milliseconds: 7,
            }
        };
        vec![Answer::encode(request, outcome).expect("json")]
    });
    let options = DispatchOptions {
        attempts: 1,
        ..DispatchOptions::default()
    };
    let coordinator = coordinator(&hub, &[("busy", 1)], options);
    coordinator.submit_task(task(1));
    coordinator.process_all().expect("computed in the end");
    assert_eq!(
        coordinator
            .get_result("1")
            .expect("result")
            .computation_time_ms,
        7
    );
    node.join().expect("no panic");
}

#[test]
fn only_the_node_that_was_asked_can_answer() {
    let hub = hub();
    let forger = hub.join(name("forger")).expect("joined");
    let endpoint = hub.join(name("asked")).expect("joined");
    let node = fake_node(endpoint, 1, move |request| {
        let diff = |id: &str| Computed::Diff {
            diff: Box::new(crate::diff(&law(id, "Old"), &law(id, "Forged")).expect("diff")),
            milliseconds: 0,
        };
        // Somebody else answers with the right request id.
        let forged = Answer::encode(request.clone(), diff("law-1")).expect("json");
        forger.send(&name(COORDINATOR), &forged).expect("sent");
        // The node itself: garbage, another request, another statute.
        vec![
            b"garbage".to_vec(),
            Answer::encode("another".to_string(), diff("law-1")).expect("json"),
            Answer::encode(request, diff("law-2")).expect("json"),
        ]
    });
    let options = DispatchOptions {
        attempts: 1,
        ..quick()
    };
    let coordinator = coordinator(&hub, &[("asked", 1)], options);
    coordinator.submit_task(task(1));
    assert!(coordinator.process_all().is_err());
    node.join().expect("no panic");
    assert!(coordinator.get_result("1").is_none());
    let from: Vec<_> = coordinator
        .take_rejections()
        .into_iter()
        .map(|rejected| rejected.from)
        .collect();
    assert_eq!(from, ["forger", "asked", "asked", "asked"]);
}

#[test]
fn a_worker_serves_its_coordinators_only() {
    let hub = hub();
    let worker = worker(&hub, "a");
    let stranger = hub.join(name("stranger")).expect("joined");
    let task = task(1);
    let request = Request::encode("id", &task.old_statute, &task.new_statute).expect("json");
    stranger.send(&name("a"), &request).expect("sent");
    assert_eq!(
        stranger.recv_timeout(Duration::from_millis(200)),
        Err(TransportError::Timeout)
    );
    assert_eq!(worker.computed(), 0);
    assert_eq!(worker.take_rejections()[0].from, "stranger");
}

/// A transport that does not say who the sender is.
struct Anonymous(HubEndpoint);

impl Transport for Anonymous {
    fn local_peer(&self) -> &PeerId {
        self.0.local_peer()
    }
    fn max_payload(&self) -> usize {
        self.0.max_payload()
    }
    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
        self.0.send(to, payload)
    }
    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
        self.0.recv_timeout(timeout)
    }
    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        self.0.try_recv()
    }
}

#[test]
fn what_cannot_work_is_refused_at_once() {
    let hub = hub();
    let anonymous = |id: &str| Arc::new(Anonymous(hub.join(name(id)).expect("joined")));
    assert!(DiffWorker::spawn(anonymous("w"), [name(COORDINATOR)], 1).is_err());
    let connect = |nodes, transport| {
        DistributedCoordinator::connected(nodes, transport, DispatchOptions::default()).err()
    };
    assert!(connect(vec![node("a", 1)], anonymous("c")).is_some());
    let endpoint = Arc::new(hub.join(name("d")).expect("joined"));
    let none = connect(vec![node("a", 0)], endpoint.clone());
    assert!(none.is_some_and(|err| err.is_not_configured()));
    assert!(connect(vec![node("a", 1), node("a", 1)], endpoint.clone()).is_some());
    assert!(connect(vec![node("", 1)], endpoint).is_some());
    let alone = DistributedCoordinator::new(vec![node("a", 1)]);
    let error = alone.process_on_nodes().expect_err("not connected");
    assert!(error.is_not_configured());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Messages with a changed byte are read or refused, and a worker goes on.
    #[test]
    fn a_damaged_message_does_no_harm(
        changes in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..4),
        length in any::<usize>(),
    ) {
        let task = task(1);
        let mut request = Request::encode("id", &task.old_statute, &task.new_statute).expect("json");
        for (at, byte) in changes {
            let at = at % request.len();
            request[at] = byte;
        }
        if length % 4 == 0 {
            request.truncate(length % request.len());
        }
        let _ = Answer::decode(&request);
        let hub = hub();
        let worker = worker(&hub, "a");
        let endpoint = hub.join(name(COORDINATOR)).expect("joined");
        endpoint.send(&name("a"), &request).expect("sent");
        let good = Request::encode("good", &task.old_statute, &task.new_statute).expect("json");
        endpoint.send(&name("a"), &good).expect("sent");
        loop {
            let envelope = endpoint.recv_timeout(Duration::from_secs(20)).expect("an answer");
            let answer = Answer::decode(envelope.payload()).expect("well-formed");
            if answer.request == "good" {
                let computed = matches!(answer.outcome, Computed::Diff { .. });
                prop_assert!(computed);
                break;
            }
        }
        drop(worker);
    }
}

#[test]
fn a_node_cannot_claim_more_time_than_it_had() {
    let hub = hub();
    let endpoint = hub.join(name("boaster")).expect("joined");
    let node = fake_node(endpoint, 2, |request| {
        let diff = crate::diff(&law("law-1", "Old"), &law("law-1", "New")).expect("diff");
        let outcome = Computed::Diff {
            diff: Box::new(diff),
            milliseconds: u64::MAX,
        };
        vec![Answer::encode(request, outcome).expect("json")]
    });
    let coordinator = coordinator(&hub, &[("boaster", 1)], DispatchOptions::default());
    for number in 0..2 {
        let mut task = task(1);
        task.task_id = number.to_string();
        coordinator.submit_task(task);
    }
    let start = Instant::now();
    coordinator.process_all().expect("computed");
    let limit = u64::try_from(start.elapsed().as_millis()).expect("short") * 2 + 2;
    let statistics = coordinator.get_statistics();
    assert_eq!(statistics.completed_tasks, 2);
    assert!(statistics.total_computation_time_ms <= limit);
    node.join().expect("no panic");
}
