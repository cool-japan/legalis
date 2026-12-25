use super::*;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use std::time::Duration;

#[test]
fn test_registry_node_creation() {
    let mut node = RegistryNode::new(
        GeographicRegion::NorthAmerica,
        "https://na.registry.example.com".to_string(),
    );

    assert_eq!(node.region, GeographicRegion::NorthAmerica);
    assert_eq!(node.status, NodeStatus::Active);
    assert!(node.is_healthy());

    node.add_jurisdiction("US".to_string());
    assert!(node.serves_jurisdiction("US"));
    assert!(!node.serves_jurisdiction("UK"));
}

#[test]
fn test_registry_mesh_operations() {
    let mesh = RegistryMesh::new();

    let node1 = RegistryNode::new(
        GeographicRegion::NorthAmerica,
        "https://na.example.com".to_string(),
    );
    let node1_id = node1.node_id;

    mesh.register_node(node1);
    assert_eq!(mesh.node_count(), 1);

    let retrieved = mesh.get_node(node1_id);
    assert!(retrieved.is_some());

    mesh.remove_node(node1_id);
    assert_eq!(mesh.node_count(), 0);
}

#[test]
fn test_jurisdiction_routing() {
    let mesh = RegistryMesh::new();
    let mut router = JurisdictionRouter::new();

    let mut node = RegistryNode::new(
        GeographicRegion::EuropeanUnion,
        "https://eu.example.com".to_string(),
    );
    node.add_jurisdiction("UK".to_string());
    let node_id = node.node_id;

    mesh.register_node(node);

    let rule = RoutingRule::closest(GeographicRegion::EuropeanUnion);
    router.add_rule("UK".to_string(), rule);

    let routed = router.route("UK", &mesh);
    assert_eq!(routed, Some(node_id));
}

#[test]
fn test_sovereignty_policy_strict() {
    let policy = SovereigntyPolicy::strict(GeographicRegion::EuropeanUnion);

    assert_eq!(policy.allowed_regions.len(), 1);
    assert!(!policy.allow_cross_border_replication);
    assert!(policy.require_encryption);
}

#[test]
fn test_sovereignty_manager() {
    let manager = SovereigntyManager::new();
    let policy = SovereigntyPolicy::strict(GeographicRegion::EuropeanUnion);

    manager.add_policy("GDPR".to_string(), policy);
    assert_eq!(manager.policy_count(), 1);

    let node = RegistryNode::new(
        GeographicRegion::EuropeanUnion,
        "https://eu.example.com".to_string(),
    );

    let undeclared = manager
        .check_storage("GDPR", &node)
        .expect_err("not known to encrypt");
    assert!(undeclared.to_string().contains("encrypted at rest"));
    manager.declare_encryption_at_rest(node.node_id, true);
    assert!(manager.validate_storage("GDPR", &node));

    let us_node = RegistryNode::new(
        GeographicRegion::NorthAmerica,
        "https://us.example.com".to_string(),
    );

    manager.declare_encryption_at_rest(us_node.node_id, true);
    assert!(!manager.validate_storage("GDPR", &us_node));

    // The declaration can be withdrawn.
    manager.declare_encryption_at_rest(node.node_id, false);
    assert!(!manager.validate_storage("GDPR", &node));
}

#[test]
fn test_global_namespace() {
    let namespace = GlobalNamespace::new();

    let info = NamespaceInfo::new(
        "US".to_string(),
        "United States Federal Law".to_string(),
        "US Congress".to_string(),
    );

    assert!(namespace.register_namespace("us-federal".to_string(), info));
    assert_eq!(namespace.namespace_count(), 1);

    let fqn = namespace.create_fqn("us-federal", "title-18-sec-1001");
    assert_eq!(fqn, "us-federal::title-18-sec-1001");

    let parsed = namespace.parse_fqn(&fqn);
    assert_eq!(
        parsed,
        Some(("us-federal".to_string(), "title-18-sec-1001".to_string()))
    );
}

#[test]
fn test_replication_strategy() {
    let sync = ReplicationStrategy::synchronous();
    assert!(matches!(sync.mode, ReplicationMode::Synchronous));
    assert_eq!(sync.max_staleness_seconds, 0);

    let async_strat = ReplicationStrategy::asynchronous(60);
    assert!(matches!(async_strat.mode, ReplicationMode::Asynchronous));
    assert_eq!(async_strat.max_staleness_seconds, 60);

    let quorum = ReplicationStrategy::quorum(3);
    assert!(matches!(
        quorum.mode,
        ReplicationMode::Quorum { quorum_size: 3 }
    ));
}

#[test]
fn test_replication_manager() {
    let manager = ReplicationManager::new(ReplicationStrategy::synchronous());

    let source = Uuid::new_v4();
    let targets = vec![Uuid::new_v4(), Uuid::new_v4()];

    manager.record_replication(source, targets.clone(), 50, true);
    manager.record_replication(source, targets, 75, true);

    let stats = manager.statistics();
    assert_eq!(stats.total_replications, 2);
    assert_eq!(stats.successful_replications, 2);
    assert_eq!(stats.success_rate(), 1.0);
}

#[test]
fn test_geographic_region_latency() {
    let na = GeographicRegion::NorthAmerica;
    let eu = GeographicRegion::EuropeanUnion;
    let ap = GeographicRegion::AsiaPacific;

    assert_eq!(na.default_latency_to(&na), 5);
    assert_eq!(na.default_latency_to(&eu), 80);
    assert_eq!(eu.default_latency_to(&ap), 200);
}

#[test]
fn test_routing_rule_sovereignty() {
    let rule = RoutingRule::closest(GeographicRegion::EuropeanUnion)
        .with_sovereignty(vec![GeographicRegion::EuropeanUnion]);

    assert!(rule.sovereignty_required);
    assert!(rule.allows_region(&GeographicRegion::EuropeanUnion));
    assert!(!rule.allows_region(&GeographicRegion::NorthAmerica));
}

#[test]
fn test_node_capacity_management() {
    let mut node = RegistryNode::new(
        GeographicRegion::AsiaPacific,
        "https://ap.example.com".to_string(),
    );

    assert!(node.has_capacity());

    node.set_load(0.95);
    assert!(!node.has_capacity());

    node.set_load(0.5);
    assert!(node.has_capacity());

    node.status = NodeStatus::Maintenance;
    assert!(!node.has_capacity());
}

#[test]
fn test_sovereignty_cross_border_validation() {
    let manager = SovereigntyManager::new();
    let policy = SovereigntyPolicy::relaxed(vec![
        GeographicRegion::EuropeanUnion,
        GeographicRegion::NorthAmerica,
    ]);

    manager.add_policy("TRANSATLANTIC".to_string(), policy);

    assert!(manager.validate_replication(
        "TRANSATLANTIC",
        &GeographicRegion::EuropeanUnion,
        &GeographicRegion::NorthAmerica
    ));

    assert!(!manager.validate_replication(
        "TRANSATLANTIC",
        &GeographicRegion::EuropeanUnion,
        &GeographicRegion::AsiaPacific
    ));
}

#[test]
fn test_mesh_closest_node() {
    let mesh = RegistryMesh::new();

    let na_node = RegistryNode::new(
        GeographicRegion::NorthAmerica,
        "https://na.example.com".to_string(),
    );
    let eu_node = RegistryNode::new(
        GeographicRegion::EuropeanUnion,
        "https://eu.example.com".to_string(),
    );

    mesh.register_node(na_node);
    mesh.register_node(eu_node);

    let closest = mesh.closest_node(&GeographicRegion::NorthAmerica);
    assert!(closest.is_some());
    assert_eq!(closest.unwrap().region, GeographicRegion::NorthAmerica);
}

#[test]
fn test_replication_statistics() {
    let manager = ReplicationManager::new(ReplicationStrategy::asynchronous(60));

    let source = Uuid::new_v4();
    manager.record_replication(source, vec![Uuid::new_v4()], 100, true);
    manager.record_replication(source, vec![Uuid::new_v4()], 200, true);
    manager.record_replication(source, vec![Uuid::new_v4()], 150, false);

    let stats = manager.statistics();
    assert_eq!(stats.total_replications, 3);
    assert_eq!(stats.successful_replications, 2);
    assert_eq!(stats.failed_replications, 1);
    assert_eq!(stats.average_latency_ms, 150);
    assert!((stats.success_rate() - 0.666).abs() < 0.01);
}

#[test]
fn test_least_loaded_routing() {
    let mesh = RegistryMesh::new();
    let mut router = JurisdictionRouter::new();

    let mut node1 = RegistryNode::new(
        GeographicRegion::NorthAmerica,
        "https://na1.example.com".to_string(),
    );
    node1.set_load(0.8);
    node1.add_jurisdiction("US".to_string());
    let _node1_id = node1.node_id;

    let mut node2 = RegistryNode::new(
        GeographicRegion::NorthAmerica,
        "https://na2.example.com".to_string(),
    );
    node2.set_load(0.3);
    node2.add_jurisdiction("US".to_string());
    let node2_id = node2.node_id;

    mesh.register_node(node1);
    mesh.register_node(node2);

    let rule = RoutingRule::least_loaded();
    router.add_rule("US".to_string(), rule);

    let routed = router.route("US", &mesh);
    assert_eq!(routed, Some(node2_id)); // Should route to less loaded node
}

#[test]
fn test_namespace_removal() {
    let namespace = GlobalNamespace::new();
    let info = NamespaceInfo::new(
        "TEST".to_string(),
        "Test Jurisdiction".to_string(),
        "Test Authority".to_string(),
    );

    namespace.register_namespace("test".to_string(), info);
    assert_eq!(namespace.namespace_count(), 1);

    assert!(namespace.remove_namespace("test"));
    assert_eq!(namespace.namespace_count(), 0);
    assert!(!namespace.remove_namespace("test"));
}

#[test]
fn test_node_heartbeat() {
    let mut node = RegistryNode::new(
        GeographicRegion::Africa,
        "https://af.example.com".to_string(),
    );

    let first_heartbeat = node.last_heartbeat;
    std::thread::sleep(std::time::Duration::from_millis(10));
    node.heartbeat();

    assert!(node.last_heartbeat > first_heartbeat);
    assert!(node.is_healthy());
}

#[test]
fn test_replication_log_management() {
    let manager = ReplicationManager::new(ReplicationStrategy::quorum(2));

    manager.record_replication(Uuid::new_v4(), vec![Uuid::new_v4()], 50, true);
    assert_eq!(manager.get_log().len(), 1);

    manager.clear_log();
    assert_eq!(manager.get_log().len(), 0);
}

#[test]
fn test_mesh_latency_matrix() {
    let mesh = RegistryMesh::new();

    let node1_id = Uuid::new_v4();
    let node2_id = Uuid::new_v4();

    mesh.set_latency(node1_id, node2_id, 150);

    assert_eq!(mesh.get_latency(node1_id, node2_id), Some(150));
    assert_eq!(mesh.get_latency(node2_id, node1_id), Some(150)); // Symmetric
}

fn node(region: GeographicRegion, endpoint: &str) -> RegistryNode {
    let mut node = RegistryNode::new(region, endpoint.to_string());
    node.add_jurisdiction("X".to_string());
    node
}

#[test]
fn replication_needs_region_encryption_at_rest_and_https() {
    use GeographicRegion::{AsiaPacific, EuropeanUnion, NorthAmerica};
    let manager = SovereigntyManager::new();
    manager.add_policy(
        "X".into(),
        SovereigntyPolicy::relaxed(vec![EuropeanUnion, NorthAmerica]).require_encryption(),
    );
    let eu = node(EuropeanUnion, "https://eu.example");
    let us = node(NorthAmerica, "https://us.example");
    let ap = node(AsiaPacific, "https://ap.example");
    let refusal = |to: &RegistryNode| {
        manager
            .check_replication("X", &eu, to)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    };
    assert!(refusal(&us).contains("at rest"));
    manager.declare_encryption_at_rest(us.node_id, true);
    manager.declare_encryption_at_rest(ap.node_id, true);
    assert!(refusal(&us).is_empty());
    assert!(refusal(&ap).contains("may not be replicated"));
    let mut plain = us.clone();
    plain.endpoint = "http://us.example".into();
    assert!(refusal(&plain).contains("in transit"));
    // Regions alone cannot show the encryption.
    assert!(!manager.validate_replication("X", &EuropeanUnion, &NorthAmerica));
    assert!(manager.validate_replication("X", &EuropeanUnion, &EuropeanUnion));
    // Same region, but not one that may hold the data (accepted by 0.1.6).
    manager.add_policy("S".into(), SovereigntyPolicy::strict(EuropeanUnion));
    assert!(!manager.validate_replication("S", &AsiaPacific, &AsiaPacific));
}

#[test]
fn round_trips_are_smoothed() {
    let mesh = RegistryMesh::new();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let ms = Duration::from_millis;
    assert_eq!(mesh.record_round_trip(a, b, ms(80)), ms(80));
    // 7/8 * 80 + 1/8 * 800 = 170; then 7/8 * 170 + 1/8 * 80 = 158.75.
    assert_eq!(mesh.record_round_trip(a, b, ms(800)), ms(170));
    assert_eq!(
        mesh.record_round_trip(b, a, ms(80)),
        Duration::from_micros(158_750)
    );
    assert_eq!(mesh.get_latency(a, b), Some(159));
    mesh.record_round_trip(a, b, Duration::MAX);
    mesh.set_latency(a, b, 10);
    assert_eq!(mesh.get_latency(b, a), Some(10));
}

#[test]
fn measurements_come_before_assumptions_in_the_mesh_and_the_router() {
    use GeographicRegion::{AsiaPacific, EuropeanUnion, NorthAmerica};
    let mesh = RegistryMesh::new();
    let mut vantage = node(AsiaPacific, "https://ap");
    vantage.status = NodeStatus::Maintenance;
    let ap = mesh.register_node(vantage);
    let na = mesh.register_node(node(NorthAmerica, "https://na"));
    let eu = mesh.register_node(node(EuropeanUnion, "https://eu"));
    let mut router = JurisdictionRouter::new();
    router.add_rule("X".into(), RoutingRule::closest(AsiaPacific));

    // Nothing measured: the assumed table (150 ms against 200 ms).
    let assumed = mesh.latency_to_region(na, &AsiaPacific).expect("node");
    assert_eq!(
        (assumed.round_trip.as_millis(), assumed.measured),
        (150, false)
    );
    assert_eq!(router.route("X", &mesh), Some(na));

    mesh.set_latency(ap, na, 300);
    assert_eq!(
        router.route("X", &mesh),
        Some(eu),
        "300 measured, 200 assumed"
    );
    mesh.set_latency(ap, eu, 310);
    assert_eq!(router.route("X", &mesh), Some(na));
    assert_eq!(mesh.closest_node(&AsiaPacific).map(|n| n.node_id), Some(na));

    // A removed node takes its measurements with it.
    assert!(mesh.remove_node(ap));
    assert_eq!(mesh.get_latency(ap, na), None);
    assert!(mesh.latency_to_region(ap, &AsiaPacific).is_none());
}

#[test]
fn routing_stays_in_the_allowed_regions() {
    use GeographicRegion::{EuropeanUnion, NorthAmerica};
    let mesh = RegistryMesh::new();
    let us = mesh.register_node(node(NorthAmerica, "https://us"));
    let mut router = JurisdictionRouter::new();
    for rule in [
        RoutingRule::closest(NorthAmerica),
        RoutingRule::least_loaded(),
        RoutingRule::primary(us),
    ] {
        router.add_rule("X".into(), rule.clone());
        assert_eq!(router.route("X", &mesh), Some(us));
        router.add_rule("X".into(), rule.with_sovereignty(vec![EuropeanUnion]));
        assert_eq!(router.route("X", &mesh), None);
    }
}

#[test]
fn nodes_without_a_recent_heartbeat_are_not_active() {
    let start = Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .expect("time");
    let clock = Arc::new(FixedClock::new(start));
    let mesh = RegistryMesh::new().with_clock(clock.clone());
    let id = mesh.register_node(node(GeographicRegion::Africa, "https://af"));
    assert!(
        mesh.active_nodes().is_empty(),
        "its clock is not the mesh's"
    );
    assert!(mesh.heartbeat(id));
    assert_eq!(mesh.active_nodes().len(), 1);
    clock.set(start + chrono::Duration::seconds(60));
    assert!(mesh.active_nodes().is_empty());
    assert!(!mesh.heartbeat(Uuid::new_v4()));
}

#[test]
fn assumed_latency_is_symmetric() {
    use GeographicRegion::{AsiaPacific, EuropeanUnion};
    assert_eq!(AsiaPacific.default_latency_to(&EuropeanUnion), 200);
    assert_eq!(EuropeanUnion.default_latency_to(&AsiaPacific), 200);
}

#[test]
fn auto_traits_are_kept() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + Clone>() {}
    check::<RegistryMesh>();
    check::<SovereigntyManager>();
}
