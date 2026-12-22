//! The Redis client against the in-process RESP2 / RESP3 mock: commands,
//! authentication, protocol negotiation, pipelines, retries that never
//! repeat a non-idempotent command, deadlines, cancellation, pub/sub, TLS
//! and hostile replies.
#![cfg(feature = "redis")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::redis::{
    Command, NegotiatedProtocol, Pipeline, Protocol, PubSubEvent, RedisClient, RedisCredentials,
    RedisError, RedisTimeouts, ReplyLimits, ScanOptions, SetOptions, Ttl, Value, glob_escape,
};
use legalis_net::test_util::TestPki;
use legalis_net::test_util::resp::MockRedisServer;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);

fn fast_retries() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(3)
        .initial_backoff(Duration::from_millis(5))
        .max_backoff(Duration::from_millis(20))
}

fn client(server: &MockRedisServer) -> Result<RedisClient, NetError> {
    RedisClient::builder("127.0.0.1", server.port())
        .retry_policy(fast_retries())
        .build()
}

fn redis_error(err: &NetError) -> Option<&RedisError> {
    err.as_redis()
}

#[tokio::test]
async fn string_key_and_hash_helpers() -> TestResult {
    let server = MockRedisServer::start()?;
    for protocol in [Protocol::Resp2, Protocol::Resp3] {
        let redis = RedisClient::builder("127.0.0.1", server.port())
            .protocol(protocol)
            .build()?;
        redis.call(Command::new("FLUSHALL")).await?;
        redis.ping().await?;
        assert_eq!(redis.get("missing").await?, None);
        assert!(redis.set("k", b"v1", SetOptions::new()).await?);
        assert!(!redis.set("k", b"v2", SetOptions::new().nx()).await?);
        assert!(redis.set("k", b"v3", SetOptions::new().xx()).await?);
        assert!(!redis.set("other", b"v", SetOptions::new().xx()).await?);
        assert_eq!(redis.get("k").await?.as_deref(), Some(&b"v3"[..]));
        assert_eq!(redis.ttl("k").await?, Ttl::Persistent);
        assert_eq!(redis.ttl("missing").await?, Ttl::Missing);
        assert!(
            redis
                .set("t", b"x", SetOptions::new().px(Duration::from_millis(1500)))
                .await?
        );
        assert_eq!(
            redis.ttl("t").await?,
            Ttl::Remaining(Duration::from_millis(1500))
        );
        assert!(redis.expire("k", Duration::from_secs(10)).await?);
        assert!(!redis.expire("missing", Duration::from_secs(10)).await?);
        server.advance(Duration::from_secs(2));
        assert_eq!(redis.get("t").await?, None, "expired");
        assert_eq!(redis.incr("n").await?, 1);
        assert_eq!(redis.incr_by("n", -5).await?, -4);
        redis.mset(&[("a", "1"), ("b", "2")]).await?;
        assert_eq!(
            redis.mget(&["a", "nope", "b"]).await?,
            vec![Some(b"1".to_vec()), None, Some(b"2".to_vec())]
        );
        assert_eq!(redis.exists(&["a", "b", "nope"]).await?, 2);
        assert_eq!(redis.del(&["a", "b", "nope"]).await?, 2);
        assert_eq!(redis.hset("h", &[("f1", "x"), ("f2", "y")]).await?, 2);
        assert_eq!(redis.hget("h", "f1").await?.as_deref(), Some(&b"x"[..]));
        assert!(redis.hexists("h", "f2").await?);
        assert_eq!(redis.hincr_by("h", "count", 3).await?, 3);
        let mut all = redis.hgetall("h").await?;
        all.sort();
        assert_eq!(
            all,
            vec![
                (b"count".to_vec(), b"3".to_vec()),
                (b"f1".to_vec(), b"x".to_vec()),
                (b"f2".to_vec(), b"y".to_vec())
            ]
        );
        assert_eq!(redis.hgetall("missing").await?, Vec::new());
        assert_eq!(redis.hdel("h", &["f1", "zz"]).await?, 1);
        // Type errors are typed server errors.
        let err = redis.get("h").await.err().ok_or("WRONGTYPE expected")?;
        let code = redis_error(&err)
            .and_then(RedisError::server_error)
            .map(|e| e.code().to_string());
        assert_eq!(code.as_deref(), Some("WRONGTYPE"));
        // Refused before sending.
        let err = redis
            .set("k", b"v", SetOptions::new().ex(Duration::ZERO))
            .await
            .err()
            .ok_or("zero expiry refused")?;
        assert!(matches!(
            redis_error(&err),
            Some(RedisError::InvalidRequest { .. })
        ));
        let none: [&str; 0] = [];
        assert!(redis.del(&none).await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn binary_safe_keys_and_values_cannot_inject_commands() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = client(&server)?;
    let key = b"k\r\nFLUSHALL\r\n".to_vec();
    let value: Vec<u8> = (0..=255).collect();
    redis.set("keep", b"1", SetOptions::new()).await?;
    redis.set(&key, &value, SetOptions::new()).await?;
    assert_eq!(redis.get(&key).await?, Some(value));
    assert_eq!(redis.get("keep").await?.as_deref(), Some(&b"1"[..]));
    assert_eq!(server.command_count("FLUSHALL"), 0);
    Ok(())
}

#[tokio::test]
async fn resp3_negotiation_and_fallback() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = RedisClient::builder("127.0.0.1", server.port())
        .protocol(Protocol::Resp3)
        .client_name("legalis-test")
        .build()?;
    assert_eq!(redis.protocol().await?, NegotiatedProtocol::Resp3);
    redis.hset("h", &[("a", "1")]).await?;
    let reply = redis.call(Command::new("HGETALL").arg("h")).await?;
    assert!(matches!(reply, Value::Map(_)), "RESP3 map, got {reply:?}");
    assert_eq!(server.client_names(), vec!["legalis-test".to_string()]);

    let old = MockRedisServer::builder().resp2_only().start()?;
    let prefer = RedisClient::builder("127.0.0.1", old.port())
        .protocol(Protocol::PreferResp3)
        .build()?;
    assert_eq!(prefer.protocol().await?, NegotiatedProtocol::Resp2);
    prefer.ping().await?;
    let strict = RedisClient::builder("127.0.0.1", old.port())
        .protocol(Protocol::Resp3)
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    let err = strict.ping().await.err().ok_or("RESP3 refused")?;
    assert!(
        matches!(redis_error(&err), Some(RedisError::Resp3Unsupported(_))),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn authentication_and_database_selection() -> TestResult {
    let server = MockRedisServer::builder()
        .password("default-pw")
        .user("cache", "cache-pw")
        .start()?;
    for (protocol, credentials) in [
        (Protocol::Resp2, RedisCredentials::password("default-pw")?),
        (
            Protocol::Resp2,
            RedisCredentials::user("cache", "cache-pw")?,
        ),
        (
            Protocol::Resp3,
            RedisCredentials::user("cache", "cache-pw")?,
        ),
        (Protocol::Resp3, RedisCredentials::password("default-pw")?),
    ] {
        let redis = RedisClient::builder("127.0.0.1", server.port())
            .credentials(credentials)
            .allow_auth_without_tls(true)
            .protocol(protocol)
            .database(3)
            .build()?;
        redis.set("in-db-3", b"x", SetOptions::new()).await?;
    }
    let db0 = RedisClient::builder("127.0.0.1", server.port())
        .credentials(RedisCredentials::password("default-pw")?)
        .allow_auth_without_tls(true)
        .build()?;
    assert_eq!(db0.get("in-db-3").await?, None, "databases are separate");

    for protocol in [Protocol::Resp2, Protocol::Resp3] {
        let wrong = RedisClient::builder("127.0.0.1", server.port())
            .credentials(RedisCredentials::user("cache", "nope")?)
            .allow_auth_without_tls(true)
            .protocol(protocol)
            .retry_policy(fast_retries())
            .build()?;
        let err = wrong.ping().await.err().ok_or("refused")?;
        assert!(
            matches!(redis_error(&err), Some(RedisError::AuthenticationFailed(_))),
            "{err:?}"
        );
        assert!(!format!("{err:?} {err}").contains("nope"));
    }
    let anonymous = client(&server)?;
    let err = anonymous.ping().await.err().ok_or("NOAUTH")?;
    assert!(matches!(
        redis_error(&err),
        Some(RedisError::AuthenticationRequired)
    ));

    // Passwords never reach the recorded commands, Debug or errors.
    for command in server.commands() {
        let joined = command.join(" ");
        assert!(
            !joined.contains("-pw") && !joined.contains("nope"),
            "{joined}"
        );
    }
    let builder =
        RedisClient::builder("h", 1).credentials(RedisCredentials::user("cache", "cache-pw")?);
    assert!(!format!("{builder:?}").contains("cache-pw"));
    let err = builder.build().err().ok_or("TLS required")?;
    assert!(matches!(
        redis_error(&err),
        Some(RedisError::AuthRequiresTls)
    ));
    let err = RedisClient::from_url("redis://:cache-pw@127.0.0.1/")
        .err()
        .ok_or("TLS required")?;
    assert!(matches!(
        redis_error(&err),
        Some(RedisError::AuthRequiresTls)
    ));
    Ok(())
}

#[tokio::test]
async fn pipelines_report_errors_per_command() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = client(&server)?;
    redis.hset("h", &[("f", "v")]).await?;
    let replies = redis
        .pipeline(
            &Pipeline::new()
                .add(Command::new("SET").arg("a").arg("1"))
                .add(Command::new("INCR").arg("h"))
                .add(Command::new("INCR").arg("a"))
                .add(Command::new("GET").arg("a")),
        )
        .await?;
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0], Ok(Value::Simple("OK".into())));
    assert!(replies[1].as_ref().is_err_and(|e| e.code() == "WRONGTYPE"));
    assert_eq!(replies[2], Ok(Value::Integer(2)));
    assert_eq!(replies[3], Ok(Value::Bulk(b"2".to_vec())));
    assert!(redis.pipeline(&Pipeline::new()).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_lost_reply_is_never_answered_by_sending_again() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = client(&server)?;
    redis.set("n", b"10", SetOptions::new()).await?;

    // INCR executes, the reply is lost: the outcome is unknown, and the
    // client does not send INCR a second time.
    server.drop_reply_to("INCRBY", 1);
    let err = redis.incr("n").await.err().ok_or("outcome unknown")?;
    assert!(
        matches!(redis_error(&err), Some(RedisError::OutcomeUnknown { command, .. }) if command == "INCRBY"),
        "{err:?}"
    );
    assert_eq!(server.command_count("INCRBY"), 1);
    assert_eq!(redis.get("n").await?.as_deref(), Some(&b"11"[..]));

    // SET NX, DEL and PUBLISH are not repeated either.
    server.drop_reply_to("SET", 1);
    assert!(
        redis
            .set("lock", b"me", SetOptions::new().nx())
            .await
            .is_err()
    );
    server.drop_reply_to("PUBLISH", 1);
    assert!(redis.publish("events", b"once").await.is_err());
    assert_eq!(server.publish_count("events"), 1);

    // A read-only command is retried on a new connection.
    let before = server.connections();
    let gets = server.command_count("GET");
    server.drop_reply_to("GET", 1);
    assert_eq!(redis.get("n").await?.as_deref(), Some(&b"11"[..]));
    assert_eq!(server.command_count("GET"), gets + 2);
    assert!(server.connections() > before);

    // So is a plain SET (same effect and reply when repeated) and an
    // explicitly idempotent command.
    server.drop_reply_to("SET", 1);
    assert!(redis.set("plain", b"v", SetOptions::new()).await?);
    server.drop_reply_to("HSET", 1);
    let reply = redis
        .call(
            Command::new("HSET")
                .arg("hh")
                .arg("f")
                .arg("v")
                .idempotent(),
        )
        .await;
    assert!(reply.is_ok(), "{reply:?}");

    // An idempotent pipeline is retried; a mixed one is not.
    server.drop_reply_to("GET", 1);
    let p = Pipeline::new()
        .add(Command::new("GET").arg("n"))
        .add(Command::new("TTL").arg("n"));
    assert_eq!(redis.pipeline(&p).await?.len(), 2);
    server.drop_reply_to("GET", 1);
    let p = Pipeline::new()
        .add(Command::new("GET").arg("n"))
        .add(Command::new("INCR").arg("n"));
    let err = redis.pipeline(&p).await.err().ok_or("unknown")?;
    assert!(matches!(
        redis_error(&err),
        Some(RedisError::OutcomeUnknown { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn retries_give_up_under_the_policy() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = client(&server)?;
    server.drop_reply_to("GET", 5);
    let err = redis.get("k").await.err().ok_or("gave up")?;
    assert!(
        matches!(err, NetError::RetryExhausted { attempts: 3, .. }),
        "{err:?}"
    );
    assert_eq!(server.command_count("GET"), 3);
    Ok(())
}

#[tokio::test]
async fn per_command_deadlines_and_no_stale_replies() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = RedisClient::builder("127.0.0.1", server.port())
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    redis.set("a", b"A", SetOptions::new()).await?;
    redis.set("b", b"B", SetOptions::new()).await?;

    server.stall_reply_to("GET", Duration::from_millis(600), 1);
    let err = redis
        .call(
            Command::new("GET")
                .arg("a")
                .timeout(Duration::from_millis(100)),
        )
        .await
        .err()
        .ok_or("deadline")?;
    assert!(err.is_timeout(), "{err:?}");
    assert!(err.to_string().contains("GET"), "{err}");
    // The late "A" must not be taken as the answer to the next command.
    assert_eq!(redis.get("b").await?.as_deref(), Some(&b"B"[..]));

    // A caller that drops its future mid-command (select!, timeout).
    server.stall_reply_to("GET", Duration::from_millis(600), 1);
    let abandoned = tokio::time::timeout(Duration::from_millis(100), redis.get("a")).await;
    assert!(abandoned.is_err(), "the outer timeout fired");
    assert_eq!(redis.get("b").await?.as_deref(), Some(&b"B"[..]));

    // The default operation timeout applies too.
    let strict = RedisClient::builder("127.0.0.1", server.port())
        .timeouts(RedisTimeouts::new().operation(Duration::from_millis(100)))
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    server.stall_reply_to("PING", Duration::from_millis(600), 1);
    assert!(strict.ping().await.err().is_some_and(|e| e.is_timeout()));
    Ok(())
}

#[tokio::test]
async fn reconnects_after_the_server_drops_connections() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = client(&server)?;
    redis.set("k", b"v", SetOptions::new()).await?;
    server.kill_connections();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(redis.get("k").await?.as_deref(), Some(&b"v"[..]));
    assert_eq!(server.connections(), 2);
    Ok(())
}

#[tokio::test]
async fn scan_with_an_escaped_namespace() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = client(&server)?;
    for i in 0..30 {
        redis
            .set(format!("ns[1]:{i}"), b"v", SetOptions::new())
            .await?;
    }
    redis.set("ns1:x", b"v", SetOptions::new()).await?;
    redis.set("other", b"v", SetOptions::new()).await?;
    let pattern = format!("{}*", glob_escape("ns[1]:"));
    let options = ScanOptions::new().pattern(&pattern).count(7);
    let mut keys = redis.scan_all(&options, 100).await?;
    keys.sort();
    assert_eq!(keys.len(), 30, "the unescaped [1] would also match ns1:x");
    let err = redis.scan_all(&options, 10).await.err().ok_or("limit")?;
    assert!(matches!(
        redis_error(&err),
        Some(RedisError::LimitExceeded { .. })
    ));
    let first = redis.scan(0, &options).await?;
    assert!(!first.is_last());
    assert_eq!(redis.del(&keys).await?, 30);
    Ok(())
}

#[tokio::test]
async fn subscriber_receives_messages_and_resubscribes() -> TestResult {
    let server = MockRedisServer::start()?;
    for protocol in [Protocol::Resp2, Protocol::Resp3] {
        let redis = RedisClient::builder("127.0.0.1", server.port())
            .protocol(protocol)
            .retry_policy(fast_retries())
            .build()?;
        let mut subscriber = redis.subscriber();
        assert!(subscriber.next().await.is_err(), "nothing subscribed");
        subscriber.subscribe(&["laws", "laws"]).await?;
        subscriber.psubscribe(&["court.*"]).await?;
        assert_eq!(redis.publish("laws", b"enacted").await?, 1);
        assert_eq!(redis.publish("court.tokyo", b"ruling").await?, 1);
        assert_eq!(redis.publish("unrelated", b"x").await?, 0);
        let first = tokio::time::timeout(WAIT, subscriber.next()).await??;
        let second = tokio::time::timeout(WAIT, subscriber.next()).await??;
        match (first, second) {
            (PubSubEvent::Message(a), PubSubEvent::Message(b)) => {
                assert_eq!((a.channel(), a.payload()), (&b"laws"[..], &b"enacted"[..]));
                assert_eq!(b.pattern(), Some(&b"court.*"[..]));
                assert_eq!(b.channel(), b"court.tokyo");
            }
            other => panic!("unexpected {other:?}"),
        }

        // The server drops every connection: the subscriber reconnects,
        // subscribes again and says so.
        server.kill_connections();
        let event = tokio::time::timeout(WAIT, subscriber.next()).await??;
        assert!(
            matches!(event, PubSubEvent::Reconnected { .. }),
            "{event:?}"
        );
        server.wait_for_subscribers(1, WAIT)?;
        assert_eq!(redis.publish("laws", b"again").await?, 1);
        match tokio::time::timeout(WAIT, subscriber.next()).await?? {
            PubSubEvent::Message(m) => assert_eq!(m.payload(), b"again"),
            other => panic!("unexpected {other:?}"),
        }
        subscriber.unsubscribe(&["laws"]).await?;
        subscriber.punsubscribe(&["court.*"]).await?;
        assert_eq!(redis.publish("laws", b"gone").await?, 0);
        drop(subscriber);
    }
    Ok(())
}

#[tokio::test]
async fn idle_subscriber_probes_with_ping() -> TestResult {
    let server = MockRedisServer::start()?;
    let redis = client(&server)?;
    let mut subscriber = redis.subscriber().ping_interval(Duration::from_millis(50));
    subscriber.subscribe(&["quiet"]).await?;
    let waited = tokio::time::timeout(Duration::from_millis(300), subscriber.next()).await;
    assert!(waited.is_err(), "no message, no event");
    assert!(server.command_count("PING") >= 1);
    Ok(())
}

#[tokio::test]
async fn tls_with_a_private_ca() -> TestResult {
    let pki = TestPki::generate()?;
    let server = MockRedisServer::builder()
        .tls(&pki)
        .user("cache", "pw")
        .start()?;
    let redis = RedisClient::builder("localhost", server.port())
        .tls(pki.tls_options())
        .credentials(RedisCredentials::user("cache", "pw")?)
        .protocol(Protocol::Resp3)
        .build()?;
    redis.set("k", b"v", SetOptions::new()).await?;
    assert_eq!(redis.get("k").await?.as_deref(), Some(&b"v"[..]));
    assert!(redis.target().starts_with("rediss://"));

    // The public roots do not trust the test CA.
    let untrusted = RedisClient::builder("localhost", server.port())
        .retry_policy(RetryPolicy::no_retries())
        .tls(legalis_net::TlsOptions::new())
        .build()?;
    let err = untrusted.ping().await.err().ok_or("untrusted")?;
    assert!(
        matches!(&err, NetError::Transport { kind, .. } if *kind == legalis_net::TransportKind::Tls),
        "{err:?}"
    );
    Ok(())
}

/// A one-shot server that answers every connection with `reply`.
fn hostile_server(reply: Vec<u8>) -> Result<u16, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        if let Ok((mut tcp, _)) = listener.accept() {
            let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
            let mut request = [0_u8; 256];
            let _ = tcp.read(&mut request);
            let _ = tcp.write_all(&reply);
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    Ok(port)
}

#[tokio::test]
async fn hostile_replies_are_bounded() -> TestResult {
    let mut deep = Vec::new();
    for _ in 0..100 {
        deep.extend_from_slice(b"*1\r\n");
    }
    deep.extend_from_slice(b":1\r\n");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("huge bulk", b"$999999999999\r\n".to_vec()),
        ("huge array", b"*99999999\r\n".to_vec()),
        ("deep nesting", deep),
        ("bad type", b"?3\r\n".to_vec()),
        ("bad integer", b":12x\r\n".to_vec()),
        ("bare line end", b"\r\n".to_vec()),
        ("line end before a valid reply", b"\r\n+OK\r\n".to_vec()),
    ];
    for (what, reply) in cases {
        let port = hostile_server(reply)?;
        let redis = RedisClient::builder("127.0.0.1", port)
            .reply_limits(
                ReplyLimits::new()
                    .max_bulk_len(1 << 20)
                    .max_elements(10_000),
            )
            .retry_policy(RetryPolicy::no_retries())
            .build()?;
        let err = redis
            .call(Command::new("GET").arg("k"))
            .await
            .err()
            .ok_or(what)?;
        assert!(matches!(err, NetError::Protocol { .. }), "{what}: {err:?}");
    }
    // The same through a helper that does not go through `call` directly.
    let port = hostile_server(b"\r\n".to_vec())?;
    let redis = RedisClient::builder("127.0.0.1", port)
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    let err = redis
        .ping()
        .await
        .err()
        .ok_or("ping accepted a bare CR LF")?;
    assert!(matches!(err, NetError::Protocol { .. }), "ping: {err:?}");
    Ok(())
}

/// A server that accepts connections and never answers (a paused or
/// overloaded Redis).
struct SilentServer {
    port: u16,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SilentServer {
    fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut held = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while !flag.load(std::sync::atomic::Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                if let Ok((stream, _)) = listener.accept() {
                    held.push(stream);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        Ok(Self {
            port,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for SilentServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A command's deadline covers the whole call: waiting for the shared
/// connection, connecting and the handshake, and every retry.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_deadline_bounds_the_whole_call() -> TestResult {
    let server = SilentServer::start()?;
    for protocol in [Protocol::Resp2, Protocol::Resp3] {
        let redis = RedisClient::builder("127.0.0.1", server.port)
            .protocol(protocol)
            .retry_policy(fast_retries())
            .build()?;
        let started = std::time::Instant::now();
        let err = redis
            .call(
                Command::new("GET")
                    .arg("k")
                    .timeout(Duration::from_millis(300)),
            )
            .await
            .err()
            .ok_or("a silent server answered")?;
        let took = started.elapsed();
        assert!(took < Duration::from_millis(800), "{protocol:?}: {took:?}");
        assert!(
            matches!(&err, NetError::Timeout { .. })
                || matches!(&err, NetError::RetryExhausted { last, .. } if matches!(**last, NetError::Timeout { .. })),
            "{err:?}"
        );
    }

    // A second caller waiting behind a slow command on the shared
    // connection gives up at its own deadline.
    let redis = RedisClient::builder("127.0.0.1", server.port)
        .retry_policy(fast_retries())
        .build()?;
    let slow = redis.clone();
    let blocker = tokio::spawn(async move {
        slow.call(Command::new("GET").arg("k").timeout(Duration::from_secs(4)))
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    let err = redis
        .call(
            Command::new("GET")
                .arg("k")
                .timeout(Duration::from_millis(300)),
        )
        .await
        .err()
        .ok_or("answered")?;
    let took = started.elapsed();
    assert!(took < Duration::from_millis(800), "{took:?} {err:?}");
    blocker.abort();
    Ok(())
}
