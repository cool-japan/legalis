//! The resilient request layer against the in-process mock server: retry
//! sequencing with an injected clock and random source, Retry-After,
//! idempotency rules, timeouts, the size limit, status errors, redaction and
//! TLS trust.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use legalis_net::http::{HttpClient, Method, Request, RetryPolicy};
use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse, ScriptedRandom};
use legalis_net::{NetError, TimeoutScope, TransportKind};

const WAIT: Duration = Duration::from_secs(5);

fn policy() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(3)
        .initial_backoff(Duration::from_millis(100))
        .max_backoff(Duration::from_secs(10))
}

fn client_with(
    server: &MockHttpServer,
    clock: &Arc<ManualClock>,
    random: ScriptedRandom,
    policy: RetryPolicy,
) -> HttpClient {
    HttpClient::builder(server.client_options())
        .clock(clock.clone())
        .random_source(Arc::new(random))
        .retry_policy(policy)
        .attempt_timeout(Duration::from_secs(10))
        .build()
        .expect("client must build")
}

fn client(server: &MockHttpServer, clock: &Arc<ManualClock>) -> HttpClient {
    // The random values equal the backoff ceilings (100 ms, 200 ms), so the
    // full-jitter delays are exactly the ceilings.
    client_with(
        server,
        clock,
        ScriptedRandom::new([100_000_000, 200_000_000]),
        policy(),
    )
}

#[tokio::test]
async fn fail_twice_then_succeed_uses_jittered_backoff() {
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/flaky").respond_sequence([
        MockResponse::new(503),
        MockResponse::new(502),
        MockResponse::text(200, "finally"),
    ]);
    let clock = Arc::new(ManualClock::new());
    let response = client(&server, &clock)
        .send(Request::get(&server.url("/flaky")).expect("request"))
        .await
        .expect("third attempt succeeds");
    assert_eq!(response.text().expect("text"), "finally");
    assert_eq!(response.attempts(), 3);
    assert_eq!(server.request_count(), 3);
    assert_eq!(
        clock.sleeps(),
        vec![Duration::from_millis(100), Duration::from_millis(200)]
    );
}

#[tokio::test]
async fn jitter_draws_below_the_ceiling() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/j")
        .respond_sequence([MockResponse::new(500), MockResponse::ok()]);
    let clock = Arc::new(ManualClock::new());
    // 150_000_000 mod (100_000_000 + 1) = 49_999_999 ns.
    let client = client_with(
        &server,
        &clock,
        ScriptedRandom::constant(150_000_000),
        policy(),
    );
    client
        .send(Request::get(&server.url("/j")).expect("request"))
        .await
        .expect("success");
    assert_eq!(clock.sleeps(), vec![Duration::from_nanos(49_999_999)]);
}

#[tokio::test]
async fn exhausted_retries_report_attempts_and_last_status() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/down")
        .respond(MockResponse::text(503, "maintenance"));
    let clock = Arc::new(ManualClock::new());
    let err = client(&server, &clock)
        .send(Request::get(&server.url("/down")).expect("request"))
        .await
        .expect_err("must fail");
    match &err {
        NetError::RetryExhausted { attempts, last, .. } => {
            assert_eq!(*attempts, 3);
            assert!(
                matches!(last.as_ref(), NetError::Status { status: 503, body_excerpt, .. } if body_excerpt == "maintenance"),
                "{last:?}"
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(err.status(), Some(503));
    assert_eq!(server.request_count(), 3);
    assert_eq!(clock.sleeps().len(), 2);
}

#[tokio::test]
async fn send_any_status_returns_the_final_response() {
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/gone").respond(MockResponse::new(404));
    server.on("GET", "/busy").respond(MockResponse::new(503));
    let clock = Arc::new(ManualClock::new());
    let client = client(&server, &clock);
    let gone = client
        .send_any_status(Request::get(&server.url("/gone")).expect("request"))
        .await
        .expect("404 is returned");
    assert_eq!((gone.status(), gone.attempts()), (404, 1));
    let busy = client
        .send_any_status(Request::get(&server.url("/busy")).expect("request"))
        .await
        .expect("503 is returned after retries");
    assert_eq!((busy.status(), busy.attempts()), (503, 3));
}

#[tokio::test]
async fn non_retryable_status_is_not_retried() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/bad")
        .respond(MockResponse::text(400, "nope"));
    server.on("GET", "/ni").respond(MockResponse::new(501));
    let clock = Arc::new(ManualClock::new());
    let client = client(&server, &clock);
    for path in ["/bad", "/ni"] {
        let err = client
            .send(Request::get(&server.url(path)).expect("request"))
            .await
            .expect_err("must fail");
        assert!(matches!(err, NetError::Status { .. }), "{err:?}");
    }
    assert_eq!(server.request_count(), 2);
    assert!(clock.sleeps().is_empty());
}

#[tokio::test]
async fn retry_after_seconds_replaces_backoff() {
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/rl").respond_sequence([
        MockResponse::new(429).header("Retry-After", "7"),
        MockResponse::ok(),
    ]);
    let clock = Arc::new(ManualClock::new());
    let response = client(&server, &clock)
        .send(Request::get(&server.url("/rl")).expect("request"))
        .await
        .expect("success");
    assert_eq!(response.attempts(), 2);
    assert_eq!(clock.sleeps(), vec![Duration::from_secs(7)]);
}

#[tokio::test]
async fn retry_after_http_date_is_relative_to_the_clock() {
    let server = MockHttpServer::start().expect("server");
    let wall = UNIX_EPOCH + Duration::from_secs(1_445_412_450);
    let later = httpdate::fmt_http_date(wall + Duration::from_secs(30));
    server.on("GET", "/d").respond_sequence([
        MockResponse::new(503).header("Retry-After", &later),
        MockResponse::ok(),
    ]);
    let clock = Arc::new(ManualClock::starting_at(wall));
    client(&server, &clock)
        .send(Request::get(&server.url("/d")).expect("request"))
        .await
        .expect("success");
    assert_eq!(clock.sleeps(), vec![Duration::from_secs(30)]);
}

#[tokio::test]
async fn retry_after_beyond_the_maximum_stops() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/long")
        .respond(MockResponse::new(503).header("Retry-After", "3600"));
    let clock = Arc::new(ManualClock::new());
    let err = client(&server, &clock)
        .send(Request::get(&server.url("/long")).expect("request"))
        .await
        .expect_err("must stop");
    assert_eq!(err.status(), Some(503));
    assert_eq!(server.request_count(), 1);
    assert!(clock.sleeps().is_empty());
}

/// A delta-seconds value too large for u64 is an effectively infinite wait,
/// not a malformed header to be ignored: the client stops retrying, also
/// with a policy that sets no limits of its own, and never panics on the
/// time arithmetic.
#[tokio::test]
async fn overflowing_retry_after_stops_retries() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/forever")
        .respond(MockResponse::new(503).header("Retry-After", "99999999999999999999"));
    let clock = Arc::new(ManualClock::new());
    let err = client(&server, &clock)
        .send(Request::get(&server.url("/forever")).expect("request"))
        .await
        .expect_err("must stop");
    assert_eq!(err.status(), Some(503));
    assert_eq!(server.request_count(), 1);
    assert!(clock.sleeps().is_empty());

    let unlimited = RetryPolicy::new()
        .max_attempts(3)
        .max_retry_after(Duration::MAX)
        .no_max_elapsed();
    let err = client_with(&server, &clock, ScriptedRandom::constant(0), unlimited)
        .send(Request::get(&server.url("/forever")).expect("request"))
        .await
        .expect_err("must stop");
    assert_eq!(err.status(), Some(503));
    assert_eq!(server.request_count(), 2);
    assert!(clock.sleeps().is_empty(), "{:?}", clock.sleeps());
}

#[tokio::test]
async fn max_elapsed_budget_stops_retries() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/slowfail")
        .respond(MockResponse::new(500));
    let clock = Arc::new(ManualClock::new());
    let policy = policy()
        .max_attempts(10)
        .max_elapsed(Duration::from_millis(250));
    let client = client_with(
        &server,
        &clock,
        ScriptedRandom::new([100_000_000, 200_000_000]),
        policy,
    );
    let err = client
        .send(Request::get(&server.url("/slowfail")).expect("request"))
        .await
        .expect_err("must stop");
    // 100 ms fits the 250 ms budget, the following 200 ms does not.
    assert!(
        matches!(err, NetError::RetryExhausted { attempts: 2, .. }),
        "{err:?}"
    );
    assert_eq!(clock.sleeps(), vec![Duration::from_millis(100)]);
}

#[tokio::test]
async fn non_idempotent_post_is_not_retried() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/orders")
        .respond_sequence([MockResponse::new(503), MockResponse::new(201)]);
    let clock = Arc::new(ManualClock::new());
    let request = Request::post(&server.url("/orders"))
        .expect("request")
        .json(&serde_json::json!({"item": 1}))
        .expect("json");
    let err = client(&server, &clock)
        .send(request)
        .await
        .expect_err("the 503 must be returned");
    assert!(
        matches!(err, NetError::Status { status: 503, .. }),
        "{err:?}"
    );
    assert_eq!(server.request_count(), 1);
    assert!(clock.sleeps().is_empty());
}

#[tokio::test]
async fn post_with_idempotency_key_is_retried_and_sends_the_key() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/orders")
        .respond_sequence([MockResponse::new(503), MockResponse::new(201)]);
    let clock = Arc::new(ManualClock::new());
    let request = Request::post(&server.url("/orders"))
        .expect("request")
        .json(&serde_json::json!({"item": 1}))
        .expect("json")
        .idempotency_key("order-77")
        .expect("key");
    let response = client(&server, &clock)
        .send(request)
        .await
        .expect("retried");
    assert_eq!((response.status(), response.attempts()), (201, 2));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for r in &requests {
        assert_eq!(r.header("idempotency-key"), Some("order-77"));
        assert_eq!(r.body_text(), r#"{"item":1}"#);
    }
}

#[tokio::test]
async fn post_marked_idempotent_is_retried() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/q")
        .respond_sequence([MockResponse::new(500), MockResponse::ok()]);
    let clock = Arc::new(ManualClock::new());
    let request = Request::new(Method::Post, &server.url("/q"))
        .expect("request")
        .idempotent(true);
    let response = client(&server, &clock)
        .send(request)
        .await
        .expect("retried");
    assert_eq!(response.attempts(), 2);
}

#[tokio::test]
async fn connection_reset_is_retried_for_get_only() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/r")
        .respond_sequence([MockResponse::reset(), MockResponse::text(200, "ok")]);
    server
        .on("POST", "/r")
        .respond_sequence([MockResponse::reset(), MockResponse::ok()]);
    let clock = Arc::new(ManualClock::new());
    let client = client(&server, &clock);
    let ok = client
        .send(Request::get(&server.url("/r")).expect("request"))
        .await
        .expect("retried after reset");
    assert_eq!(ok.attempts(), 2);

    let err = client
        .send(Request::post(&server.url("/r")).expect("request"))
        .await
        .expect_err("a reset POST is not retried");
    assert!(
        matches!(
            err,
            NetError::Transport {
                kind: TransportKind::Io,
                ..
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn refused_connection_is_a_connect_error_after_retries() {
    let refusing = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = refusing.local_addr().expect("addr");
    drop(refusing);
    let server = MockHttpServer::start().expect("server");
    let clock = Arc::new(ManualClock::new());
    let err = client(&server, &clock)
        .send(Request::get(&format!("http://{addr}/")).expect("request"))
        .await
        .expect_err("nothing listens");
    match err {
        NetError::RetryExhausted {
            attempts: 3, last, ..
        } => assert!(
            matches!(
                *last,
                NetError::Transport {
                    kind: TransportKind::Connect,
                    ..
                }
            ),
            "{last:?}"
        ),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn attempt_timeout_fires_and_is_retried() {
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/slow").respond_sequence([
        MockResponse::ok().delay(Duration::from_secs(3)),
        MockResponse::text(200, "fast"),
    ]);
    let clock = Arc::new(ManualClock::new());
    let client = HttpClient::builder(server.client_options())
        .clock(clock.clone())
        .random_source(Arc::new(ScriptedRandom::constant(0)))
        .retry_policy(policy())
        .attempt_timeout(Duration::from_millis(200))
        .build()
        .expect("client");
    let started = Instant::now();
    let response = client
        .send(Request::get(&server.url("/slow")).expect("request"))
        .await
        .expect("second attempt is fast");
    assert_eq!(response.text().expect("text"), "fast");
    assert_eq!(response.attempts(), 2);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn attempt_timeout_without_retries_is_a_typed_timeout() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/slow")
        .respond(MockResponse::ok().delay(Duration::from_secs(3)));
    let client = HttpClient::builder(server.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .attempt_timeout(Duration::from_millis(150))
        .build()
        .expect("client");
    let err = client
        .send(Request::get(&server.url("/slow")).expect("request"))
        .await
        .expect_err("times out");
    assert!(
        matches!(err, NetError::Timeout { scope: TimeoutScope::Attempt, after, .. } if after == Duration::from_millis(150)),
        "{err:?}"
    );
    assert!(err.is_timeout());
}

#[tokio::test]
async fn total_timeout_bounds_the_whole_operation() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/slow")
        .respond(MockResponse::ok().delay(Duration::from_secs(3)));
    let client = HttpClient::builder(server.client_options())
        .attempt_timeout(Duration::from_secs(5))
        .total_timeout(Duration::from_millis(250))
        .build()
        .expect("client");
    let started = Instant::now();
    let err = client
        .send(Request::get(&server.url("/slow")).expect("request"))
        .await
        .expect_err("times out");
    assert!(
        matches!(
            err,
            NetError::Timeout {
                scope: TimeoutScope::Total,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn response_size_limit_uses_content_length_and_streaming() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/big")
        .respond(MockResponse::ok().body(vec![b'x'; 1000]));
    let mut chunked = b"3e8\r\n".to_vec();
    chunked.extend(vec![b'y'; 1000]);
    chunked.extend(b"\r\n0\r\n\r\n");
    server.on("GET", "/stream").respond(
        MockResponse::ok()
            .header("Transfer-Encoding", "chunked")
            .body(chunked),
    );
    server
        .on("GET", "/small")
        .respond(MockResponse::ok().body(vec![b'z'; 100]));
    let client = HttpClient::builder(server.client_options())
        .max_response_bytes(100)
        .build()
        .expect("client");
    for path in ["/big", "/stream"] {
        let err = client
            .send(Request::get(&server.url(path)).expect("request"))
            .await
            .expect_err("too large");
        assert!(
            matches!(err, NetError::TooLarge { limit: 100, .. }),
            "{path}: {err:?}"
        );
    }
    let ok = client
        .send(Request::get(&server.url("/small")).expect("request"))
        .await
        .expect("exactly at the limit");
    assert_eq!(ok.body().len(), 100);
    let raised = client
        .send(
            Request::get(&server.url("/big"))
                .expect("request")
                .max_response_bytes(2000),
        )
        .await
        .expect("per-request limit");
    assert_eq!(raised.body().len(), 1000);
}

#[tokio::test]
async fn status_error_excerpt_is_bounded() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/err")
        .respond(MockResponse::new(400).body(vec![b'e'; 10_000]));
    let client = HttpClient::new(&server.client_options()).expect("client");
    match client
        .send(Request::get(&server.url("/err")).expect("request"))
        .await
    {
        Err(NetError::Status { body_excerpt, .. }) => {
            assert!(body_excerpt.len() <= legalis_net::http::BODY_EXCERPT_LIMIT + 3);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn json_helpers_round_trip() {
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Echo {
        name: String,
        n: u32,
    }
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/item").respond(MockResponse::json(
        200,
        &serde_json::json!({"name": "a", "n": 1}),
    ));
    server.on("POST", "/item").respond_with(|req| {
        MockResponse::new(200)
            .header("content-type", "application/json")
            .body(req.body().to_vec())
    });
    let client = HttpClient::new(&server.client_options()).expect("client");
    let got: Echo = client.get_json(&server.url("/item")).await.expect("get");
    assert_eq!(
        got,
        Echo {
            name: "a".into(),
            n: 1
        }
    );
    let echoed: Echo = client
        .post_json(
            &server.url("/item"),
            &serde_json::json!({"name": "b", "n": 2}),
        )
        .await
        .expect("post");
    assert_eq!(echoed.n, 2);
    let requests = server.requests();
    assert_eq!(requests[1].header("content-type"), Some("application/json"));
    assert_eq!(requests[0].header("accept"), Some("application/json"));
    let bad: Result<Echo, _> = client.get_json(&server.url("/nope")).await;
    assert!(matches!(bad, Err(NetError::Status { status: 404, .. })));
}

/// A `MakeWriter` collecting log output in memory.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn credentials_never_reach_errors_or_logs() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/secret").respond(MockResponse::new(503));
    let clock = Arc::new(ManualClock::new());
    let url = format!(
        "http://admin:pa55word@{}/secret?access_token=t0ken123&page=2",
        server.addr()
    );
    let request = Request::get(&url)
        .expect("request")
        .bearer_auth("b3arer-xyz")
        .expect("auth")
        .header("Cookie", "sid=c00kie")
        .expect("cookie");
    let shown_request = format!("{request:?}");
    let err = client(&server, &clock)
        .send(request)
        .await
        .expect_err("503");
    let logs = String::from_utf8_lossy(
        &captured
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    assert!(logs.contains("retrying request"), "{logs}");
    assert!(logs.contains("REDACTED"), "{logs}");
    for text in [err.to_string(), format!("{err:?}"), shown_request, logs] {
        for secret in ["pa55word", "t0ken123", "b3arer-xyz", "c00kie"] {
            assert!(!text.contains(secret), "{secret} leaked in: {text}");
        }
    }
    // The server did receive the credentials.
    let recorded = server.requests();
    assert_eq!(
        recorded[0].header("authorization"),
        Some("Bearer b3arer-xyz")
    );
    assert_eq!(recorded[0].query(), Some("access_token=t0ken123&page=2"));
}

#[tokio::test]
async fn tls_server_is_trusted_through_its_pki_only() {
    let server = MockHttpServer::start_tls().expect("tls server");
    server
        .on("GET", "/s")
        .respond(MockResponse::text(200, "secure"));
    let trusted = HttpClient::new(&server.client_options()).expect("client");
    let response = trusted
        .send(Request::get(&server.url("/s")).expect("request"))
        .await
        .expect("trusted handshake");
    assert_eq!(response.text().expect("text"), "secure");
    assert!(server.requests()[0].is_tls());

    // Public roots only: the test CA is unknown; TLS failures are not
    // retried.
    let untrusted = HttpClient::builder(legalis_net::HttpClientOptions::new().no_proxy())
        .clock(Arc::new(ManualClock::new()))
        .build()
        .expect("client");
    let err = untrusted
        .send(Request::get(&server.url("/s")).expect("request"))
        .await
        .expect_err("unknown CA");
    assert!(
        matches!(
            err,
            NetError::Transport {
                kind: TransportKind::Tls,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(legalis_net::is_certificate_error(&err));
    server
        .wait_for_failures(1, WAIT)
        .expect("the server saw the failed handshake");
    assert_eq!(server.request_count(), 1);
}

#[test]
fn wall_clock_is_injected() {
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(42);
    let clock = ManualClock::starting_at(wall);
    assert_eq!(legalis_net::http::Clock::wall_time(&clock), wall);
}
