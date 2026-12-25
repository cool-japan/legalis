use super::*;
use crate::distributed::CrdtOperation;
use legalis_core::clock::FixedClock;
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use proptest::prelude::*;
use std::collections::BTreeMap;

const NOW: i64 = 1_800_000_000;

fn key(seed: u8) -> SigningKey {
    SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([seed; 32]),
    )
    .expect("key")
}

fn clock() -> Arc<dyn Clock> {
    Arc::new(FixedClock::from_unix_seconds(NOW).expect("clock"))
}

struct Dc {
    key: SigningKey,
    registry: DistributedRegistry,
}

fn dc(name: &str, node: &str, seed: u8) -> Dc {
    Dc {
        key: key(seed),
        registry: DistributedRegistry::new(node.into(), vec![node.into()], name.into()),
    }
}

/// The same key again (keys are not `Clone`; they are deterministic here).
fn again(key: &SigningKey) -> SigningKey {
    SigningKey::from_secret_bytes(key.export_secret().expose()).expect("copy")
}

fn config(local: &str, own: &SigningKey, peers: &[(&str, &SigningKey)]) -> DcSyncConfig {
    let mut config = DcSyncConfig::new(local, Arc::new(again(own))).with_clock(clock());
    for (name, key) in peers {
        config = config.with_peer(*name, key.public_key().clone());
    }
    config
}

/// Starts a TLS mock server that answers with B's real handler.
fn serve(
    server: &MockHttpServer,
    handler: Arc<DcSyncServer>,
    registry: Arc<Mutex<DistributedRegistry>>,
) {
    server
        .on("POST", DC_SYNC_PATH)
        .respond_with(move |request| {
            let mut registry = lock(&registry);
            match handler.handle(&mut registry, request.body()) {
                Ok(bytes) => MockResponse::new(200)
                    .header("content-type", "application/json")
                    .body(bytes),
                Err(err) => MockResponse::text(403, err.to_string()),
            }
        });
}

fn client(config: DcSyncConfig, server: &MockHttpServer) -> DcSyncClient {
    DcSyncClient::new(config, &server.client_options())
        .expect("client")
        .with_rng(Box::new(DeterministicRng::from_seed([42; 32])))
}

type Pairs = Vec<(String, String)>;
type Visible = (Vec<String>, Pairs, Pairs);
type Observed = BTreeMap<String, Visible>;

fn observe(registry: &DistributedRegistry) -> Observed {
    registry
        .crdt_entries
        .iter()
        .map(|(id, entry)| {
            let mut tags: Vec<String> = entry.active_tags().into_iter().collect();
            tags.sort();
            let mut fields: Vec<(String, String)> = entry
                .fields
                .iter()
                .map(|(k, (v, _))| (k.clone(), v.clone()))
                .collect();
            fields.sort();
            let mut metadata: Vec<(String, String)> = entry.active_metadata().into_iter().collect();
            metadata.sort();
            (id.clone(), (tags, fields, metadata))
        })
        .collect()
}

#[test]
fn two_datacenters_converge_after_concurrent_edits() {
    let mut a = dc("dc-a", "a1", 1);
    let b = dc("dc-b", "b1", 2);
    let server = MockHttpServer::start_tls().expect("server");
    a.registry
        .add_remote_datacenter("dc-b".into(), server.base_url());

    a.registry.apply_crdt_operation(
        "s1",
        CrdtOperation::AddTag {
            tag: "tax".into(),
            timestamp: 10,
        },
    );
    a.registry.apply_crdt_operation(
        "s1",
        CrdtOperation::UpdateField {
            field: "title".into(),
            value: "A-title".into(),
            timestamp: 20,
        },
    );
    a.registry.apply_crdt_operation(
        "s2",
        CrdtOperation::AddMetadata {
            key: "source".into(),
            value: "gazette".into(),
            timestamp: 3,
        },
    );
    let mut b_registry = b.registry;
    b_registry.add_remote_datacenter("dc-a".into(), "https://dc-a.invalid".into());
    b_registry.apply_crdt_operation(
        "s1",
        CrdtOperation::RemoveTag {
            tag: "tax".into(),
            timestamp: 15,
        },
    );
    b_registry.apply_crdt_operation(
        "s1",
        CrdtOperation::UpdateField {
            field: "title".into(),
            value: "B-title".into(),
            timestamp: 20,
        },
    );
    b_registry.apply_crdt_operation(
        "s3",
        CrdtOperation::AddTag {
            tag: "x".into(),
            timestamp: 5,
        },
    );
    let b_shared = Arc::new(Mutex::new(b_registry));
    let handler = Arc::new(DcSyncServer::new(config(
        "dc-b",
        &b.key,
        &[("dc-a", &a.key)],
    )));
    serve(&server, Arc::clone(&handler), Arc::clone(&b_shared));

    let client = client(config("dc-a", &a.key, &[("dc-b", &b.key)]), &server);
    let report = client.sync_with(&mut a.registry, "dc-b").expect("sync");
    assert_eq!((report.sent, report.received), (2, 2));

    let expected: Observed = [
        (
            "s1".to_string(),
            (
                vec![],
                vec![("title".to_string(), "B-title".to_string())],
                vec![],
            ),
        ),
        (
            "s2".to_string(),
            (
                vec![],
                vec![],
                vec![("source".to_string(), "gazette".to_string())],
            ),
        ),
        ("s3".to_string(), (vec!["x".to_string()], vec![], vec![])),
    ]
    .into_iter()
    .collect();
    assert_eq!(observe(&a.registry), expected);
    assert_eq!(observe(&lock(&b_shared)), expected);

    let remote = &a.registry.cross_dc_sync.remote_dcs["dc-b"];
    assert_eq!(remote.status, DcConnectionStatus::Connected);
    assert_eq!(remote.vector_clock, lock(&b_shared).local_clock);
    assert_eq!(a.registry.cross_dc_sync.last_sync["dc-b"].timestamp(), NOW);
    assert_eq!(
        lock(&b_shared).cross_dc_sync.last_sync["dc-a"].timestamp(),
        NOW
    );

    // Nothing changed since: the next exchange carries nothing.
    let report = client.sync_with(&mut a.registry, "dc-b").expect("sync");
    assert_eq!((report.sent, report.received), (0, 0));
    // A full exchange sends everything and changes nothing.
    let report = client
        .sync_full_with(&mut a.registry, "dc-b")
        .expect("sync");
    assert_eq!((report.sent, report.received), (3, 3));
    assert_eq!(observe(&a.registry), expected);

    // The request travelled over verified TLS and was signed: replaying it
    // is refused.
    let recorded = server.requests();
    assert!(recorded.iter().all(|r| r.is_tls()));
    let err = handler
        .handle(&mut lock(&b_shared), recorded[0].body())
        .expect_err("replay");
    assert!(matches!(err, ServiceError::Refused(_)), "{err}");
}

#[test]
fn forged_tampered_and_misdirected_messages_are_refused() {
    let a = dc("dc-a", "a1", 1);
    let b = dc("dc-b", "b1", 2);
    let mallory = key(9);
    let server = DcSyncServer::new(config("dc-b", &b.key, &[("dc-a", &a.key)]));
    let mut target = DistributedRegistry::new("b1".into(), vec!["b1".into()], "dc-b".into());

    let request = |from: &str, signer: &SigningKey, to: &str, issued_at: i64| {
        let mut entry = CrdtStatuteEntry::new("s".into());
        entry.apply_operation(CrdtOperation::AddTag {
            tag: "forged".into(),
            timestamp: 1,
        });
        let body = SyncBody {
            version: DC_SYNC_FORMAT_VERSION,
            kind: MessageKind::Request,
            from_dc: from.into(),
            to_dc: to.into(),
            nonce: format!("{from}-{issued_at}-{to}"),
            issued_at,
            clock: VectorClock::new(),
            entries: vec![entry],
            request_digest: None,
        };
        DcSyncConfig::new(from, Arc::new(again(signer)))
            .sign(DC_SYNC_REQUEST, &body)
            .expect("sign")
    };
    // A stranger signing as dc-a; an unknown datacenter; another target;
    // a request from long ago.
    for bytes in [
        request("dc-a", &mallory, "dc-b", NOW),
        request("dc-x", &mallory, "dc-b", NOW),
        request("dc-a", &a.key, "dc-c", NOW),
        request("dc-a", &a.key, "dc-b", NOW - 3600),
    ] {
        let err = server.handle(&mut target, &bytes).expect_err("refused");
        assert!(matches!(err, ServiceError::Refused(_)), "{err}");
    }
    // A body changed after signing.
    let honest = request("dc-a", &a.key, "dc-b", NOW);
    let text = String::from_utf8(honest.clone()).expect("utf8");
    let tampered = text.replace("forged", "f0rged");
    assert!(server.handle(&mut target, tampered.as_bytes()).is_err());
    // A response context is not a request context.
    let mut message: SignedMessage = serde_json::from_slice(&honest).expect("json");
    let signature = a
        .key
        .sign(DC_SYNC_RESPONSE, message.body.as_bytes())
        .expect("sign");
    message.signature = legalis_crypto::encoding::base64_encode(&signature.to_bytes());
    let cross = serde_json::to_vec(&message).expect("json");
    assert!(server.handle(&mut target, &cross).is_err());
    assert!(target.crdt_entries.is_empty(), "nothing merged");
    // The honest one is accepted once.
    server.handle(&mut target, &honest).expect("accepted");
    assert!(target.crdt_entries.contains_key("s"));
    assert!(server.handle(&mut target, &honest).is_err());
}

#[test]
fn a_response_from_the_wrong_signer_is_refused_and_marks_the_link() {
    let mut a = dc("dc-a", "a1", 1);
    let b = dc("dc-b", "b1", 2);
    let mallory = key(9);
    let server = MockHttpServer::start_tls().expect("server");
    a.registry
        .add_remote_datacenter("dc-b".into(), server.base_url());
    // The server answers with a handler that signs as dc-b with another key.
    let impostor = Arc::new(DcSyncServer::new(config(
        "dc-b",
        &mallory,
        &[("dc-a", &a.key)],
    )));
    serve(
        &server,
        impostor,
        Arc::new(Mutex::new(DistributedRegistry::new(
            "b1".into(),
            vec!["b1".into()],
            "dc-b".into(),
        ))),
    );
    let client = client(config("dc-a", &a.key, &[("dc-b", &b.key)]), &server);
    let err = client
        .sync_with(&mut a.registry, "dc-b")
        .expect_err("forged");
    assert!(matches!(err, ServiceError::Refused(_)), "{err}");
    assert_eq!(
        a.registry.cross_dc_sync.remote_dcs["dc-b"].status,
        DcConnectionStatus::Degraded
    );
    assert!(a.registry.cross_dc_sync.last_sync.is_empty());
}

#[test]
fn configuration_and_network_errors_are_typed() {
    let mut a = dc("dc-a", "a1", 1);
    let b = dc("dc-b", "b1", 2);
    let options = HttpClientOptions::new()
        .no_proxy()
        .timeout(Duration::from_secs(5));
    let client =
        DcSyncClient::new(config("dc-a", &a.key, &[("dc-b", &b.key)]), &options).expect("client");
    let err = client
        .sync_with(&mut a.registry, "dc-b")
        .expect_err("no endpoint");
    assert!(err.is_not_configured(), "{err}");
    a.registry
        .add_remote_datacenter("dc-c".into(), "https://dc-c.invalid".into());
    let err = client
        .sync_with(&mut a.registry, "dc-c")
        .expect_err("no key");
    assert!(err.is_not_configured(), "{err}");
    a.registry
        .add_remote_datacenter("dc-b".into(), "http://127.0.0.1:1".into());
    let err = client
        .sync_with(&mut a.registry, "dc-b")
        .expect_err("plain http");
    assert!(matches!(err, ServiceError::InvalidInput(_)), "{err}");
    let plain = DcSyncClient::new(config("dc-a", &a.key, &[("dc-b", &b.key)]), &options)
        .expect("client")
        .with_rng(Box::new(DeterministicRng::from_seed([5; 32])))
        .allow_plain_http(true);
    let err = plain
        .sync_with(&mut a.registry, "dc-b")
        .expect_err("refused port");
    assert!(matches!(err, ServiceError::Network(_)), "{err}");
    assert_eq!(
        a.registry.cross_dc_sync.remote_dcs["dc-b"].status,
        DcConnectionStatus::Disconnected
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn mutated_requests_never_panic(
        edits in proptest::collection::vec((any::<usize>(), any::<u8>(), 0u8..3), 1..6),
    ) {
        let a = key(1);
        let b = key(2);
        let server = DcSyncServer::new(config("dc-b", &b, &[("dc-a", &a)]));
        let mut entry = CrdtStatuteEntry::new("s".into());
        entry.apply_operation(CrdtOperation::AddTag { tag: "t".into(), timestamp: 1 });
        let body = SyncBody {
            version: DC_SYNC_FORMAT_VERSION,
            kind: MessageKind::Request,
            from_dc: "dc-a".into(),
            to_dc: "dc-b".into(),
            nonce: "n".into(),
            issued_at: NOW,
            clock: VectorClock::new(),
            entries: vec![entry],
            request_digest: None,
        };
        let mut bytes = DcSyncConfig::new("dc-a", Arc::new(a))
            .sign(DC_SYNC_REQUEST, &body)
            .expect("sign");
        for (position, byte, kind) in edits {
            if bytes.is_empty() {
                break;
            }
            let at = position % bytes.len();
            match kind {
                0 => bytes[at] = byte,
                1 => { bytes.remove(at); }
                _ => bytes.insert(at, byte),
            }
        }
        let mut registry = DistributedRegistry::new("b1".into(), vec!["b1".into()], "dc-b".into());
        let _ = server.handle(&mut registry, &bytes);
    }
}

fn operation(kind: u8, element: u8, value: u8, timestamp: u64) -> CrdtOperation {
    let element = format!("e{}", element % 3);
    let value = format!("v{}", value % 3);
    match kind % 5 {
        0 => CrdtOperation::AddTag {
            tag: element,
            timestamp,
        },
        1 => CrdtOperation::RemoveTag {
            tag: element,
            timestamp,
        },
        2 => CrdtOperation::UpdateField {
            field: element,
            value,
            timestamp,
        },
        3 => CrdtOperation::AddMetadata {
            key: element,
            value,
            timestamp,
        },
        _ => CrdtOperation::RemoveMetadata {
            key: element,
            timestamp,
        },
    }
}

fn observed(entry: &CrdtStatuteEntry) -> Visible {
    let mut registry = DistributedRegistry::new("x".into(), vec!["x".into()], "dc".into());
    registry.crdt_entries.insert("s".into(), entry.clone());
    observe(&registry).remove("s").unwrap_or_default()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]
    // Replicas that saw the same operations agree, whatever the split, the
    // order and the direction of merging (small timestamps force ties).
    #[test]
    fn crdt_merge_equals_applying_every_operation(
        ops in proptest::collection::vec((any::<u8>(), any::<u8>(), any::<u8>(), 0u64..4, any::<bool>()), 0..24),
        shuffle_seed in any::<u64>(),
    ) {
        let mut left = CrdtStatuteEntry::new("s".into());
        let mut right = CrdtStatuteEntry::new("s".into());
        let mut all = Vec::new();
        for (kind, element, value, timestamp, side) in &ops {
            let op = operation(*kind, *element, *value, *timestamp);
            if *side { left.apply_operation(op.clone()) } else { right.apply_operation(op.clone()) }
            all.push(op);
        }
        let mut rng = legalis_core::sim_rng::SimRng::seed_from_u64(shuffle_seed);
        rng.shuffle(&mut all);
        let mut reference = CrdtStatuteEntry::new("s".into());
        for op in all {
            reference.apply_operation(op);
        }
        let mut left_then_right = left.clone();
        left_then_right.merge(&right);
        let mut right_then_left = right.clone();
        right_then_left.merge(&left);
        prop_assert_eq!(observed(&left_then_right), observed(&reference));
        prop_assert_eq!(observed(&right_then_left), observed(&reference));
        // Merging again changes nothing.
        let mut twice = left_then_right.clone();
        twice.merge(&right);
        prop_assert_eq!(observed(&twice), observed(&reference));
    }
}

fn request_body(nonce: &str, issued_at: i64, clock: VectorClock) -> SyncBody {
    SyncBody {
        version: DC_SYNC_FORMAT_VERSION,
        kind: MessageKind::Request,
        from_dc: "dc-a".into(),
        to_dc: "dc-b".into(),
        nonce: nonce.into(),
        issued_at,
        clock,
        entries: Vec::new(),
        request_digest: None,
    }
}

fn signed(key: &SigningKey, body: &SyncBody) -> Vec<u8> {
    DcSyncConfig::new("dc-a", Arc::new(again(key)))
        .sign(DC_SYNC_REQUEST, body)
        .expect("sign")
}

#[test]
fn entries_without_a_clock_are_sent() {
    let mut registry = DistributedRegistry::new("a1".into(), vec!["a1".into()], "dc-a".into());
    let mut entry = CrdtStatuteEntry::new("s".into());
    entry.apply_operation(CrdtOperation::AddTag {
        tag: "tax".into(),
        timestamp: 1,
    });
    registry.crdt_entries.insert("s".into(), entry);
    // A full exchange, and a peer that reported a clock: nothing says that
    // it has the entry.
    assert_eq!(
        delta(&registry, &VectorClock::new()).expect("delta").len(),
        1
    );
    let known = registry.local_clock.clone();
    assert_eq!(delta(&registry, &known).expect("delta").len(), 1);
}

#[test]
fn times_and_clocks_at_the_limits_are_refused() {
    let (a, b) = (key(1), key(2));
    let server = DcSyncServer::new(config("dc-b", &b, &[("dc-a", &a)]));
    let mut target = DistributedRegistry::new("b1".into(), vec!["b1".into()], "dc-b".into());
    for issued_at in [i64::MIN, i64::MIN + 1, i64::MAX] {
        let bytes = signed(&a, &request_body("n", issued_at, VectorClock::new()));
        assert!(matches!(
            server.handle(&mut target, &bytes),
            Err(ServiceError::Refused(_))
        ));
    }
    let mut high = VectorClock::new();
    high.set("b1", u64::MAX);
    let bytes = signed(&a, &request_body("n1", NOW, high.clone()));
    assert!(server.handle(&mut target, &bytes).is_err(), "message clock");
    let mut body = request_body("n2", NOW, VectorClock::new());
    let mut entry = CrdtStatuteEntry::new("s".into());
    entry.vector_clock = high;
    body.entries.push(entry);
    let bytes = signed(&a, &body);
    assert!(server.handle(&mut target, &bytes).is_err(), "entry clock");
    assert_eq!(target.local_clock.get("b1"), 1);
    assert!(target.crdt_entries.is_empty());
}

#[test]
fn an_oversized_nonce_is_refused() {
    let (a, b) = (key(1), key(2));
    let server = DcSyncServer::new(config("dc-b", &b, &[("dc-a", &a)]));
    let mut target = DistributedRegistry::new("b1".into(), vec!["b1".into()], "dc-b".into());
    let bytes = signed(
        &a,
        &request_body(&"n".repeat(100_000), NOW, VectorClock::new()),
    );
    assert!(server.handle(&mut target, &bytes).is_err());
}
