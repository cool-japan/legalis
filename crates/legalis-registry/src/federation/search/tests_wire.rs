//! The wire format refuses every alteration: mutated requests and answers
//! either fail to open or open to exactly what was signed.

use super::*;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
use proptest::prelude::*;

const NOW: i64 = 1_800_000_000;

fn key(seed: u8) -> SigningKey {
    SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([seed; 32]),
    )
    .unwrap_or_else(|e| panic!("key: {e}"))
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::from_unix_seconds(NOW).unwrap_or_else(|| panic!("clock")))
}

struct Fixture {
    requester: FederationConfig,
    answerer: FederationConfig,
    registry: StatuteRegistry,
    request: Vec<u8>,
}

fn fixture() -> Fixture {
    let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let (key_a, key_b) = (key(1), key(2));
    let (public_a, public_b) = (key_a.public_key().clone(), key_b.public_key().clone());
    let requester = FederationConfig::new(a, Arc::new(key_a))
        .with_peer(b, public_b)
        .with_clock(clock());
    let answerer = FederationConfig::new(b, Arc::new(key_b))
        .with_peer(a, public_a)
        .with_clock(clock());
    let mut registry = StatuteRegistry::new();
    for (id, title) in [("tax-1", "Income Tax Act"), ("tax-2", "Tax Procedure Act")] {
        let statute = Statute::new(id, title, Effect::new(EffectType::Grant, "grant"));
        assert!(
            registry
                .register(crate::StatuteEntry::new(statute, "JP"))
                .is_ok()
        );
    }
    let body = Body {
        version: FEDERATED_SEARCH_FORMAT_VERSION,
        kind: Kind::Request,
        from: a,
        to: b,
        nonce: "00".repeat(32),
        issued_at: NOW,
        query: "tax".into(),
        jurisdictions: Vec::new(),
        max_results: 10,
        hits: Vec::new(),
        request_digest: None,
    };
    let request = requester
        .sign(FEDERATION_REQUEST, &body)
        .unwrap_or_else(|e| panic!("{e}"));
    Fixture {
        requester,
        answerer,
        registry,
        request,
    }
}

fn mutate(bytes: &[u8], edits: &[(usize, u8)]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for (at, byte) in edits {
        let at = at % out.len();
        out[at] = *byte;
    }
    out
}

fn canonical(body: &Body) -> String {
    serde_json::to_string(body).unwrap_or_default()
}

#[test]
fn the_genuine_exchange_opens() {
    let f = fixture();
    let server = FederatedSearchServer::new(f.answerer.clone());
    let answer = server
        .handle(&f.registry, &f.request)
        .unwrap_or_else(|e| panic!("{e}"));
    let (body, _) = f
        .requester
        .open(&answer, FEDERATION_RESPONSE, Kind::Response)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(body.hits.len(), 2);
    // The same request again is a replay.
    assert!(server.handle(&f.registry, &f.request).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn mutated_requests_are_refused_or_unchanged(
        edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..8)
    ) {
        let f = fixture();
        let expected = FederatedSearchServer::new(f.answerer.clone())
            .handle(&f.registry, &f.request)
            .ok()
            .and_then(|a| f.requester.open(&a, FEDERATION_RESPONSE, Kind::Response).ok())
            .map(|(b, _)| serde_json::to_string(&b.hits).unwrap_or_default());
        let mutated = mutate(&f.request, &edits);
        let server = FederatedSearchServer::new(f.answerer.clone());
        if let Ok(answer) = server.handle(&f.registry, &mutated) {
            let opened = f.requester.open(&answer, FEDERATION_RESPONSE, Kind::Response);
            prop_assert!(opened.is_ok());
            let hits = opened
                .map(|(b, _)| serde_json::to_string(&b.hits).unwrap_or_default())
                .ok();
            prop_assert_eq!(hits, expected);
        }
    }

    #[test]
    fn mutated_answers_are_refused_or_unchanged(
        edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..8)
    ) {
        let f = fixture();
        let answer = FederatedSearchServer::new(f.answerer.clone())
            .handle(&f.registry, &f.request)
            .unwrap_or_default();
        let original = f
            .requester
            .open(&answer, FEDERATION_RESPONSE, Kind::Response)
            .map(|(b, digest)| (canonical(&b), digest));
        prop_assert!(original.is_ok());
        let mutated = mutate(&answer, &edits);
        if let Ok((body, digest)) = f.requester.open(&mutated, FEDERATION_RESPONSE, Kind::Response) {
            prop_assert_eq!(Some((canonical(&body), digest)), original.ok());
        }
    }
}

#[test]
fn an_oversized_nonce_is_refused() {
    let f = fixture();
    let (mut body, _) = f
        .answerer
        .open(&f.request, FEDERATION_REQUEST, Kind::Request)
        .unwrap_or_else(|e| panic!("{e}"));
    body.nonce = "n".repeat(100_000);
    let request = f
        .requester
        .sign(FEDERATION_REQUEST, &body)
        .unwrap_or_else(|e| panic!("{e}"));
    let server = FederatedSearchServer::new(f.answerer);
    assert!(server.handle(&f.registry, &request).is_err());
}
