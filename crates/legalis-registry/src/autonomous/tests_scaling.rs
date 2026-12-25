//! Scaling takes effect on the platform, and the count comes from it.

use super::*;
use chrono::Duration;
use legalis_core::clock::FixedClock;
use legalis_net::k8s::{KubeConfig, WorkloadKind};
use legalis_net::test_util::k8s::{KubeFault, MockKubeApi};

const TOKEN: &str = "test-token";

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::from_unix_seconds(1_800_000_000).unwrap_or_else(|| panic!("clock")))
}

fn kube(api: &MockKubeApi) -> KubernetesScaling {
    api.accept_token(TOKEN);
    let config = KubeConfig::explicit(&api.url(), TOKEN, api.ca_pem().as_bytes())
        .unwrap_or_else(|e| panic!("config: {e}"));
    let client = legalis_net::k8s::KubeClient::builder(config)
        .http_options(api.client_options())
        .build()
        .unwrap_or_else(|e| panic!("client: {e}"));
    KubernetesScaling::new(client, WorkloadKind::Deployment, "legalis", "registry")
}

#[test]
#[allow(deprecated)]
fn without_a_backend_nothing_is_scaled() {
    let scaler = AutoScaler::new(ScalingPolicy::default_policy());
    assert_eq!(scaler.apply_scaling(ScalingDecision::ScaleUp(3)), 2);
    assert_eq!(scaler.current_node_count(), 2);
    assert!(scaler.scaling_history().is_empty());
}

#[test]
fn a_scale_up_patches_the_deployment_and_records_its_answer() {
    let api = MockKubeApi::start().unwrap_or_else(|e| panic!("{e}"));
    api.add_workload(WorkloadKind::Deployment, "legalis", "registry", 2);
    let clock = clock();
    let scaler = AutoScaler::new(ScalingPolicy::default_policy())
        .with_backend(Arc::new(kube(&api)))
        .with_clock(clock.clone());
    assert_eq!(scaler.sync_from_backend().ok(), Some(2));

    let high = LoadMetrics::new(0.95, 0.9, 5000.0, 100.0, 0.0);
    let decision = scaler.evaluate(&high);
    // ceil((0.95 - 0.7) * 2) = 1.
    assert_eq!(decision, ScalingDecision::ScaleUp(1));
    assert_eq!(scaler.try_apply_scaling(decision).ok(), Some(3));
    assert_eq!(
        api.replicas(WorkloadKind::Deployment, "legalis", "registry"),
        Some(3)
    );
    assert_eq!(scaler.current_node_count(), 3);
    let history = scaler.scaling_history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].timestamp, clock.now());
    assert_eq!(scaler.evaluate(&high), ScalingDecision::InCooldown);

    clock.advance(Duration::seconds(301));
    let low = LoadMetrics::new(0.1, 0.1, 10.0, 5.0, 0.0);
    let down = scaler.evaluate(&low);
    // ceil((0.7 - 0.1) * 3) = 2, kept at the policy minimum of 2.
    assert_eq!(down, ScalingDecision::ScaleDown(2));
    assert_eq!(scaler.try_apply_scaling(down).ok(), Some(2));
    assert_eq!(
        api.replicas(WorkloadKind::Deployment, "legalis", "registry"),
        Some(2)
    );
}

#[test]
fn a_failing_api_leaves_the_count_and_reports_the_error() {
    let api = MockKubeApi::start().unwrap_or_else(|e| panic!("{e}"));
    api.add_workload(WorkloadKind::Deployment, "legalis", "registry", 2);
    let scaler = AutoScaler::new(ScalingPolicy::default_policy())
        .with_backend(Arc::new(kube(&api)))
        .with_clock(clock());
    api.set_fault(KubeFault::Status(403));
    let refused = scaler.try_apply_scaling(ScalingDecision::ScaleUp(2));
    assert!(refused.is_err());
    assert_eq!(scaler.current_node_count(), 2);
    assert!(scaler.scaling_history().is_empty());
    api.clear_fault();

    // A workload that does not exist.
    let missing = AutoScaler::new(ScalingPolicy::default_policy()).with_backend(Arc::new(
        KubernetesScaling::new(
            legalis_net::k8s::KubeClient::builder(
                KubeConfig::explicit(&api.url(), TOKEN, api.ca_pem().as_bytes())
                    .unwrap_or_else(|e| panic!("{e}")),
            )
            .http_options(api.client_options())
            .build()
            .unwrap_or_else(|e| panic!("{e}")),
            WorkloadKind::StatefulSet,
            "legalis",
            "absent",
        ),
    ));
    assert!(
        missing
            .try_apply_scaling(ScalingDecision::ScaleUp(1))
            .is_err()
    );
}

#[test]
fn scale_down_below_zero_saturates_at_the_minimum() {
    #[derive(Debug)]
    struct Recorder(Mutex<Vec<usize>>);
    impl ScalingBackend for Recorder {
        fn current_nodes(&self) -> ServiceResult<usize> {
            Ok(1)
        }
        fn scale_to(&self, nodes: usize) -> ServiceResult<usize> {
            lock(&self.0).push(nodes);
            Ok(nodes)
        }
    }
    let recorder = Arc::new(Recorder(Mutex::new(Vec::new())));
    let mut policy = ScalingPolicy::aggressive();
    policy.min_nodes = 1;
    let scaler = AutoScaler::new(policy).with_backend(recorder.clone());
    assert_eq!(
        scaler.try_apply_scaling(ScalingDecision::ScaleUp(4)).ok(),
        Some(5)
    );
    assert_eq!(
        scaler
            .try_apply_scaling(ScalingDecision::ScaleDown(100))
            .ok(),
        Some(1)
    );
    assert_eq!(*lock(&recorder.0), vec![5, 1]);
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<AutoScaler>();
    check::<SelfHealingManager>();
    check::<BackupVerifier>();
    check::<IntrusionDetector>();
    check::<CapacityPlanner>();
    check::<CommandRecoveryExecutor>();
    check::<RecoveryOutcome>();
    check::<CapacityForecast>();
    check::<BackupManifest>();
    // New in 0.1.7; holds legalis-net's HTTP client.
    fn shared<T: Send + Sync>() {}
    shared::<KubernetesScaling>();
}
