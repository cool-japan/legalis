//! Federated search asks the peer registries over signed HTTPS and ranks
//! what they answer.

use super::*;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
use legalis_net::test_util::{MockHttpServer, MockResponse};

const NOW: i64 = 1_800_000_000;

fn key(seed: u8) -> SigningKey {
    SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([seed; 32]),
    )
    .unwrap_or_else(|e| panic!("key: {e}"))
}

fn again(key: &SigningKey) -> SigningKey {
    SigningKey::from_secret_bytes(key.export_secret().expose())
        .unwrap_or_else(|e| panic!("copy: {e}"))
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::from_unix_seconds(NOW).unwrap_or_else(|| panic!("clock")))
}

fn now() -> DateTime<Utc> {
    clock().now()
}

/// A registry whose statutes were modified `days_ago` days before NOW.
fn registry(statutes: &[(&str, &str, &str, i64)]) -> StatuteRegistry {
    let clock = clock();
    let mut registry = StatuteRegistry::new().with_clock(clock.clone());
    for (id, title, jurisdiction, days_ago) in statutes {
        let modified = now() - chrono::Duration::days(*days_ago);
        clock.set(modified);
        let statute = Statute::new(*id, *title, Effect::new(EffectType::Grant, "grant"));
        let mut entry = StatuteEntry::new(statute, *jurisdiction);
        entry.created_at = modified;
        entry.modified_at = modified;
        assert!(registry.register(entry).is_ok());
    }
    registry
}

struct Peer {
    id: Uuid,
    key: SigningKey,
    server: MockHttpServer,
}

/// Starts a TLS mock that answers with the peer's real handler; the peer
/// trusts `requester`.
fn peer(seed: u8, requester: (Uuid, &SigningKey), statutes: StatuteRegistry) -> Peer {
    let id = Uuid::from_u128(u128::from(seed));
    let key = key(seed);
    let config = FederationConfig::new(id, Arc::new(again(&key)))
        .with_peer(requester.0, requester.1.public_key().clone())
        .with_clock(clock());
    let handler = Arc::new(FederatedSearchServer::new(config));
    let registry = Arc::new(Mutex::new(statutes));
    let server = MockHttpServer::start_tls().unwrap_or_else(|e| panic!("server: {e}"));
    server
        .on("POST", FEDERATED_SEARCH_PATH)
        .respond_with(move |request| {
            let registry = lock(&registry);
            match handler.handle(&registry, request.body()) {
                Ok(bytes) => MockResponse::new(200)
                    .header("content-type", "application/json")
                    .body(bytes),
                Err(err) => MockResponse::text(403, err.to_string()),
            }
        });
    Peer { id, key, server }
}

fn metadata(peer: &Peer, trust: u8, jurisdictions: &[&str]) -> RegistryMetadata {
    RegistryMetadata {
        registry_id: peer.id,
        name: format!("peer-{}", peer.id.as_u128()),
        endpoint: peer.server.base_url(),
        api_version: "1.0.0".to_string(),
        jurisdictions: jurisdictions.iter().map(|j| j.to_string()).collect(),
        capabilities: Vec::new(),
        last_seen: now(),
        trust_level: trust,
    }
}

fn engine(
    local: (Uuid, &SigningKey),
    peers: &[(&Peer, u8, &[&str])],
    options: legalis_net::http::HttpClientOptions,
) -> FederatedQueryEngine {
    let discovery = Arc::new(RegistryDiscovery::new());
    let mut config = FederationConfig::new(local.0, Arc::new(again(local.1))).with_clock(clock());
    for (peer, trust, jurisdictions) in peers {
        discovery.register(metadata(peer, *trust, jurisdictions));
        config = config.with_peer(peer.id, peer.key.public_key().clone());
    }
    FederatedQueryEngine::new(discovery)
        .with_federation(config, &options)
        .unwrap_or_else(|e| panic!("engine: {e}"))
        .with_rng(Box::new(DeterministicRng::from_seed([9; 32])))
}

fn targeted(peers: &[&Peer], text: &str) -> FederatedQuery {
    FederatedQuery::new(text.to_string())
        .with_target_registries(peers.iter().map(|p| p.id).collect())
}

#[test]
fn without_a_federation_client_every_registry_fails_instead_of_answering_nothing() {
    let discovery = Arc::new(RegistryDiscovery::new());
    let id = Uuid::from_u128(77);
    discovery.register(RegistryMetadata {
        registry_id: id,
        name: "remote".into(),
        endpoint: "https://remote.example".into(),
        api_version: "1.0.0".into(),
        jurisdictions: Vec::new(),
        capabilities: Vec::new(),
        last_seen: now(),
        trust_level: 50,
    });
    let result = FederatedQueryEngine::new(discovery)
        .execute(FederatedQuery::new("tax".into()).with_target_registries(vec![id]));
    assert_eq!(result.registries_queried, 1);
    assert_eq!(result.successful_queries, 0);
    let error = result.registry_results[0].error.clone().unwrap_or_default();
    assert!(error.contains("not configured"), "{error}");
}

#[test]
fn the_0_1_6_aggregate_has_no_invented_scores() {
    let result = FederatedQueryResult {
        query: "q".into(),
        registry_results: vec![RegistryQueryResult {
            registry_id: Uuid::from_u128(1),
            registry_name: "r".into(),
            statute_ids: vec!["a".into(), "b".into()],
            execution_time: std::time::Duration::ZERO,
            success: true,
            error: None,
        }],
        total_statutes: 2,
        registries_queried: 1,
        successful_queries: 1,
        total_execution_time: std::time::Duration::ZERO,
    };
    for strategy in [RankingStrategy::Recency, RankingStrategy::TrustLevel] {
        let aggregated = FederatedSearchAggregator::new(strategy).aggregate(&result);
        assert!(
            aggregated.iter().all(|r| r.combined_score == 0.0),
            "{strategy:?}"
        );
        assert!(
            aggregated
                .iter()
                .all(|r| r.trust_level == 0 && r.relevance_score == 0.0)
        );
        let order: Vec<&str> = aggregated.iter().map(|r| r.statute_id.as_str()).collect();
        assert_eq!(order, vec!["a", "b"]);
    }
}

#[test]
fn peers_answer_with_ranked_verified_hits() {
    let local_key = key(1);
    let local = (Uuid::from_u128(1), &local_key);
    let a = peer(
        2,
        local,
        registry(&[
            ("a-tax", "Income Tax Act", "JP", 400),
            ("a-tax2", "Tax Procedure Act tax tax", "JP", 10),
            ("a-road", "Road Traffic Act", "JP", 5),
        ]),
    );
    let b = peer(
        3,
        local,
        registry(&[
            ("b-tax", "Corporate Tax Act", "US", 30),
            ("b-labor", "Labor Act", "US", 1),
        ]),
    );
    let engine = engine(
        local,
        &[(&a, 40, &["JP"]), (&b, 90, &["US"])],
        a.server.client_options(),
    );
    // Both mocks use test PKIs of their own; trust both by querying one
    // at a time with each server's options.
    let response = engine.search(targeted(&[&a], "tax"));
    let first = &response.result.registry_results[0];
    assert!(first.success, "{:?}", first.error);
    assert_eq!(
        first.statute_ids,
        vec!["a-tax2".to_string(), "a-tax".to_string()]
    );
    let hits = response.hits.get(&a.id).cloned().unwrap_or_default();
    assert!(hits[0].score > hits[1].score && hits[1].score > 0.0);
    assert_eq!(hits[0].modified_at, now() - chrono::Duration::days(10));

    let engine_b = self::engine(local, &[(&b, 90, &["US"])], b.server.client_options());
    let response_b = engine_b.search(targeted(&[&b], "tax"));
    assert_eq!(
        response_b.result.registry_results[0].statute_ids,
        vec!["b-tax".to_string()]
    );
}

#[test]
fn aggregation_uses_normalised_scores_trust_and_age() {
    let local_key = key(1);
    let local = (Uuid::from_u128(1), &local_key);
    let a = peer(
        4,
        local,
        registry(&[
            ("old", "Tax Act", "JP", 730),
            ("new", "Tax Act of the year", "JP", 0),
        ]),
    );
    let engine = engine(local, &[(&a, 40, &[])], a.server.client_options());
    let response = engine.search(targeted(&[&a], "tax"));
    assert_eq!(response.result.successful_queries, 1);

    let relevance =
        FederatedSearchAggregator::new(RankingStrategy::Relevance).aggregate_response(&response);
    assert_eq!(relevance[0].relevance_score, 1.0);
    assert!(relevance[1].relevance_score < 1.0 && relevance[1].relevance_score > 0.0);
    assert!(relevance.iter().all(|r| r.trust_level == 40));

    let recency = FederatedSearchAggregator::new(RankingStrategy::Recency)
        .with_clock(clock())
        .aggregate_response(&response);
    assert_eq!(recency[0].statute_id, "new");
    assert!((recency[0].combined_score - 1.0).abs() < 1e-12);
    // Two half-lives of 365 days.
    assert!(
        (recency[1].combined_score - 0.25).abs() < 1e-12,
        "{recency:?}"
    );

    let trust = Arc::new(TrustFramework::new());
    let mut metric = TrustMetric::new(a.id);
    metric.trust_score = 85;
    trust.update_metrics(metric);
    let trusted = FederatedSearchAggregator::new(RankingStrategy::TrustLevel)
        .with_trust_framework(trust)
        .aggregate_response(&response);
    assert!(
        trusted
            .iter()
            .all(|r| r.trust_level == 85 && r.combined_score == 0.85)
    );
}

#[test]
fn jurisdictions_are_filtered_by_the_peer() {
    let local_key = key(1);
    let local = (Uuid::from_u128(1), &local_key);
    let a = peer(
        5,
        local,
        registry(&[("jp", "Tax Act", "JP", 1), ("us", "Tax Act", "US", 1)]),
    );
    let engine = engine(local, &[(&a, 50, &[])], a.server.client_options());
    let response = engine.search(targeted(&[&a], "tax").with_jurisdictions(vec!["US".to_string()]));
    assert_eq!(
        response.result.registry_results[0].statute_ids,
        vec!["us".to_string()]
    );
}

#[test]
fn untrusted_tampered_and_failing_peers_are_reported_as_failures() {
    let local_key = key(1);
    let local = (Uuid::from_u128(1), &local_key);
    // The peer does not know the requester.
    let stranger = key(7);
    let a = peer(
        6,
        (Uuid::from_u128(99), &stranger),
        registry(&[("x", "Tax", "JP", 1)]),
    );
    let engine = engine(local, &[(&a, 50, &[])], a.server.client_options());
    let refused = engine.search(targeted(&[&a], "tax"));
    assert!(!refused.result.registry_results[0].success);
    assert!(refused.hits.is_empty());

    // A server that answers with bytes signed by nobody we trust.
    let server = MockHttpServer::start_tls().unwrap_or_else(|e| panic!("{e}"));
    server
        .on("POST", FEDERATED_SEARCH_PATH)
        .respond(MockResponse::json(
            200,
            &serde_json::json!({"body": "{}", "signature": ""}),
        ));
    let fake = Peer {
        id: Uuid::from_u128(8),
        key: key(8),
        server,
    };
    let engine = self::engine(local, &[(&fake, 50, &[])], fake.server.client_options());
    let tampered = engine.search(targeted(&[&fake], "tax"));
    assert!(!tampered.result.registry_results[0].success);

    // A server error.
    let failing = MockHttpServer::start_tls().unwrap_or_else(|e| panic!("{e}"));
    failing
        .on("POST", FEDERATED_SEARCH_PATH)
        .respond(MockResponse::text(500, "boom"));
    let broken = Peer {
        id: Uuid::from_u128(10),
        key: key(10),
        server: failing,
    };
    let engine = self::engine(local, &[(&broken, 50, &[])], broken.server.client_options());
    let failed = engine.search(targeted(&[&broken], "tax"));
    assert!(!failed.result.registry_results[0].success);
    assert_eq!(failed.result.successful_queries, 0);
}

#[test]
fn an_answer_replayed_from_another_query_is_refused() {
    let local_key = key(1);
    let local = (Uuid::from_u128(1), &local_key);
    let a = peer(11, local, registry(&[("x", "Tax Act", "JP", 1)]));
    let engine = engine(local, &[(&a, 50, &[])], a.server.client_options());
    let first = engine.search(targeted(&[&a], "tax"));
    assert!(first.result.registry_results[0].success);

    // Capture the genuine answer and serve it again for the next query.
    let recorded = a.server.requests();
    let config = FederationConfig::new(a.id, Arc::new(again(&a.key)))
        .with_peer(local.0, local_key.public_key().clone())
        .with_clock(clock());
    let replay_source = FederatedSearchServer::new(config);
    let answer = replay_source
        .handle(&registry(&[("x", "Tax Act", "JP", 1)]), recorded[0].body())
        .unwrap_or_else(|e| panic!("{e}"));
    let replay = MockHttpServer::start_tls().unwrap_or_else(|e| panic!("{e}"));
    replay.on("POST", FEDERATED_SEARCH_PATH).respond(
        MockResponse::new(200)
            .header("content-type", "application/json")
            .body(answer),
    );
    let replaying = Peer {
        id: a.id,
        key: again(&a.key),
        server: replay,
    };
    // A different nonce source, as a real second query has.
    let engine = self::engine(
        local,
        &[(&replaying, 50, &[])],
        replaying.server.client_options(),
    )
    .with_rng(Box::new(DeterministicRng::from_seed([77; 32])));
    let replayed = engine.search(targeted(&[&replaying], "tax"));
    let error = replayed.result.registry_results[0]
        .error
        .clone()
        .unwrap_or_default();
    assert!(error.contains("does not belong"), "{error}");
}

#[test]
fn plain_http_endpoints_need_an_opt_in() {
    let local_key = key(1);
    let local = (Uuid::from_u128(1), &local_key);
    let server = MockHttpServer::start().unwrap_or_else(|e| panic!("{e}"));
    let plain = Peer {
        id: Uuid::from_u128(12),
        key: key(12),
        server,
    };
    let engine = engine(local, &[(&plain, 50, &[])], plain.server.client_options());
    let refused = engine.search(targeted(&[&plain], "tax"));
    let error = refused.result.registry_results[0]
        .error
        .clone()
        .unwrap_or_default();
    assert!(error.contains("https://"), "{error}");
    assert_eq!(plain.server.request_count(), 0);
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<FederatedQueryEngine>();
    check::<FederatedSearchAggregator>();
    check::<FederatedHit>();
    // New in 0.1.7; holds a signing key.
    fn shared<T: Send + Sync>() {}
    shared::<FederatedSearchServer>();
}

#[test]
fn a_caller_that_panicked_does_not_disable_the_federation_managers() {
    fn poison<T: Send + 'static>(mutex: &Arc<Mutex<T>>) {
        let shared = Arc::clone(mutex);
        let _ = std::thread::spawn(move || {
            let _guard = shared.lock();
            panic!("poison the lock");
        })
        .join();
        assert!(mutex.is_poisoned());
    }
    let discovery = RegistryDiscovery::new();
    poison(&discovery.registries);
    let metadata = RegistryMetadata::new("r".into(), "https://r.invalid".into());
    let id = metadata.registry_id;
    discovery.register(metadata.clone());
    assert_eq!(discovery.list_registries().len(), 1);
    assert_eq!(discovery.get_active_registries().len(), 1);
    assert!(discovery.find_by_jurisdiction("JP").is_empty());
    assert!(discovery.update_metadata(id, metadata).is_ok());
    assert!(discovery.unregister(id));

    let peering = PeeringManager::new();
    poison(&peering.agreements);
    assert!(peering.get_agreement(id).is_none());
    assert!(peering.list_agreements(id).is_empty());
    assert!(!peering.delete_agreement(id));

    let trust = TrustFramework::new();
    poison(&trust.metrics);
    trust.recalculate_all();
    assert!(trust.get_metrics(id).is_none());
    assert_eq!(trust.get_trust_score(id), 50);
    assert!(trust.list_by_trust_level(TrustLevel::Low).is_empty());
}
