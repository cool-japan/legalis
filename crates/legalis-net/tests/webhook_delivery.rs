//! Signed webhook delivery through the retry layer, verified on the
//! receiving side exactly as a subscriber would.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use legalis_net::NetError;
use legalis_net::http::{Clock, HttpClient, RetryPolicy};
use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse, ScriptedRandom};
use legalis_net::webhook::{
    self, EVENT_ID_HEADER, ReplayGuard, SIGNATURE_HEADER, VerifyError, WebhookEvent, WebhookSecret,
    WebhookSender,
};

const T0: u64 = 1_700_000_000;

fn secret() -> WebhookSecret {
    WebhookSecret::new(b"whsec-0123456789abcdef0123456789".to_vec()).expect("secret")
}

fn sender(server: &MockHttpServer, clock: &Arc<ManualClock>) -> WebhookSender {
    let client = HttpClient::builder(server.client_options().max_redirects(0))
        .clock(clock.clone())
        .random_source(Arc::new(ScriptedRandom::constant(0)))
        .retry_policy(RetryPolicy::new().max_attempts(3))
        .build()
        .expect("client");
    WebhookSender::new(client, secret()).expect("sender")
}

#[tokio::test]
async fn delivery_is_signed_and_verifiable() {
    let server = MockHttpServer::start_tls().expect("server");
    server.on("POST", "/hooks").respond(MockResponse::new(204));
    let clock = Arc::new(ManualClock::starting_at(
        UNIX_EPOCH + Duration::from_secs(T0),
    ));
    let event = WebhookEvent::json(&serde_json::json!({"type": "statute.updated", "id": 9}))
        .expect("event");
    let report = sender(&server, &clock)
        .deliver(&server.url("/hooks"), &event)
        .await
        .expect("delivered");
    assert_eq!(report.event_id(), event.id());
    assert_eq!((report.attempts(), report.status()), (1, 204));

    let received = &server.requests()[0];
    assert_eq!(received.header(EVENT_ID_HEADER), Some(event.id()));
    assert_eq!(received.header("idempotency-key"), Some(event.id()));
    assert_eq!(received.header("content-type"), Some("application/json"));
    assert_eq!(received.body(), event.body());
    let signature = received.header(SIGNATURE_HEADER).expect("signature header");
    assert!(signature.starts_with(&format!("t={T0},v1=")), "{signature}");
    let verified = webhook::verify(
        signature,
        event.id(),
        received.body(),
        &secret(),
        webhook::DEFAULT_TOLERANCE,
        clock.wall_time(),
    )
    .expect("receiver verifies");
    assert_eq!(verified.timestamp(), T0);
    assert_eq!(verified.event_id(), event.id());
}

#[tokio::test]
async fn retries_keep_the_event_id_and_re_sign_each_attempt() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/h").respond_sequence([
        MockResponse::new(503).header("Retry-After", "40"),
        MockResponse::new(200),
    ]);
    let clock = Arc::new(ManualClock::starting_at(
        UNIX_EPOCH + Duration::from_secs(T0),
    ));
    let event =
        WebhookEvent::new("evt_fixed_1", b"{\"a\":1}".to_vec(), "application/json").expect("event");
    let report = sender(&server, &clock)
        .deliver(&server.url("/h"), &event)
        .await
        .expect("second attempt succeeds");
    assert_eq!((report.attempts(), report.status()), (2, 200));
    assert_eq!(report.elapsed(), Duration::from_secs(40));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let stamps: Vec<u64> = requests
        .iter()
        .map(|r| {
            assert_eq!(r.header(EVENT_ID_HEADER), Some("evt_fixed_1"));
            let header = r.header(SIGNATURE_HEADER).expect("signature");
            webhook::verify(
                header,
                "evt_fixed_1",
                r.body(),
                &secret(),
                Duration::from_secs(300),
                clock.wall_time(),
            )
            .expect("each attempt verifies")
            .timestamp()
        })
        .collect();
    assert_eq!(stamps, vec![T0, T0 + 40]);
}

#[tokio::test]
async fn failed_delivery_reports_attempts_and_status() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/h")
        .respond(MockResponse::text(500, "boom"));
    let clock = Arc::new(ManualClock::new());
    let event = WebhookEvent::json(&serde_json::json!({})).expect("event");
    let err = sender(&server, &clock)
        .deliver(&server.url("/h"), &event)
        .await
        .expect_err("never accepted");
    assert!(
        matches!(&err, NetError::RetryExhausted { attempts: 3, .. }),
        "{err:?}"
    );
    assert_eq!(err.status(), Some(500));

    server.on("POST", "/gone").respond(MockResponse::new(410));
    let err = sender(&server, &clock)
        .deliver(&server.url("/gone"), &event)
        .await
        .expect_err("410 is final");
    assert!(
        matches!(err, NetError::Status { status: 410, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn receiver_rejects_replay_tamper_and_stale_deliveries() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/h").respond(MockResponse::ok());
    let clock = Arc::new(ManualClock::starting_at(
        UNIX_EPOCH + Duration::from_secs(T0),
    ));
    let event = WebhookEvent::new("evt_r", b"payload".to_vec(), "text/plain").expect("event");
    let sender = sender(&server, &clock);
    sender
        .deliver(&server.url("/h"), &event)
        .await
        .expect("first");
    sender
        .deliver(&server.url("/h"), &event)
        .await
        .expect("re-send");

    let tolerance = Duration::from_secs(300);
    let guard = ReplayGuard::new(tolerance);
    let now = clock.wall_time();
    let requests = server.requests();
    let check = |r: &legalis_net::test_util::RecordedRequest| -> Result<(), VerifyError> {
        let header = r.header(SIGNATURE_HEADER).unwrap_or_default();
        let event_id = r.header(EVENT_ID_HEADER).unwrap_or_default();
        let verified = webhook::verify(header, event_id, r.body(), &secret(), tolerance, now)?;
        guard.check_and_record(&verified, now)
    };
    assert_eq!(check(&requests[0]), Ok(()));
    assert!(
        matches!(
            check(&requests[1]),
            Err(VerifyError::Replayed { ref event_id, .. }) if event_id == "evt_r"
        ),
        "a re-sent event is a replay"
    );

    let header = requests[0].header(SIGNATURE_HEADER).expect("signature");
    assert_eq!(
        webhook::verify(header, "evt_r", b"payload!", &secret(), tolerance, now),
        Err(VerifyError::Mismatch)
    );
    let much_later = now + Duration::from_secs(301);
    assert!(matches!(
        webhook::verify(
            header,
            "evt_r",
            b"payload",
            &secret(),
            tolerance,
            much_later
        ),
        Err(VerifyError::OutsideTolerance { .. })
    ));
}

/// A captured delivery re-sent with a fresh `Legalis-Event-Id` must not
/// pass: the id is covered by the signature, so renaming it breaks the MAC,
/// and the replay can neither slip past the guard nor fill it.
#[tokio::test]
async fn captured_delivery_with_a_renamed_event_id_is_rejected() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/h").respond(MockResponse::ok());
    let clock = Arc::new(ManualClock::starting_at(
        UNIX_EPOCH + Duration::from_secs(T0),
    ));
    let event = WebhookEvent::new("evt_original", b"{\"pay\":1}".to_vec(), "application/json")
        .expect("event");
    sender(&server, &clock)
        .deliver(&server.url("/h"), &event)
        .await
        .expect("delivered");
    let captured = &server.requests()[0];
    let header = captured.header(SIGNATURE_HEADER).expect("signature");

    let tolerance = Duration::from_secs(300);
    let now = clock.wall_time();
    let guard = ReplayGuard::with_capacity(tolerance, 4);
    let original = webhook::verify(
        header,
        "evt_original",
        captured.body(),
        &secret(),
        tolerance,
        now,
    )
    .expect("original verifies");
    assert_eq!(guard.check_and_record(&original, now), Ok(()));

    for n in 0..16 {
        let renamed = format!("evt_attacker_{n}");
        assert_eq!(
            webhook::verify(header, &renamed, captured.body(), &secret(), tolerance, now),
            Err(VerifyError::Mismatch),
            "a renamed replay must not verify"
        );
    }
    // Nothing reached the guard, so it still has room for real events.
    assert_eq!(guard.len(), 1);
    assert!(matches!(
        guard.check_and_record(&original, now),
        Err(VerifyError::Replayed { ref event_id, .. }) if event_id == "evt_original"
    ));
}

/// A subscriber's redirect is a failed delivery that never reaches the
/// redirect target, even through an HTTP client that follows redirects;
/// the explicit opt-in follows it.
#[tokio::test]
async fn redirects_are_not_followed_without_the_opt_in() {
    let thief = MockHttpServer::start().expect("thief");
    thief.on("POST", "/steal").respond(MockResponse::new(204));
    let subscriber = MockHttpServer::start().expect("subscriber");
    subscriber
        .on("POST", "/hooks")
        .respond(MockResponse::new(307).header("Location", &thief.url("/steal")));
    let event = WebhookEvent::json(&serde_json::json!({"type": "x"})).expect("event");

    let clock = Arc::new(ManualClock::new());
    let err = sender(&subscriber, &clock)
        .deliver(&subscriber.url("/hooks"), &event)
        .await
        .expect_err("a redirect is not a delivery");
    assert_eq!(err.status(), Some(307), "{err:?}");

    // A client built to follow redirects is made strict by the sender.
    let following = HttpClient::new(&subscriber.client_options()).expect("client");
    assert_ne!(following.max_redirects(), 0);
    let strict = WebhookSender::new(following.clone(), secret()).expect("sender");
    let err = strict
        .deliver(&subscriber.url("/hooks"), &event)
        .await
        .expect_err("a redirect is not a delivery");
    assert!(
        matches!(err, NetError::Status { status: 307, .. }),
        "{err:?}"
    );
    assert_eq!(subscriber.request_count(), 2);
    assert_eq!(thief.request_count(), 0, "nothing reaches the other origin");

    // The opt-in follows the redirect.
    let report = WebhookSender::new(following, secret())
        .expect("sender")
        .follow_redirects(true)
        .deliver(&subscriber.url("/hooks"), &event)
        .await
        .expect("followed");
    assert_eq!(report.status(), 204);
    assert_eq!(thief.request_count(), 1);
}
