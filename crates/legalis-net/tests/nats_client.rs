//! The NATS client against the in-process mock server: publish and
//! subscribe, queue groups, request/reply, headers, authentication (token,
//! password, NKey, JWT), TLS, limits, permissions, reconnection with
//! resubscription, stale-connection detection, slow consumers and hostile
//! servers.
#![cfg(feature = "nats")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use base64::Engine as _;
use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::nats::{
    Headers, NatsClient, NatsClientBuilder, NatsCredentials, NatsError, NatsTimeouts, NkeySeed,
    SubscriptionEvent,
};
use legalis_net::test_util::TestPki;
use legalis_net::test_util::nats::MockNatsServer;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);

fn fast_reconnect() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(50)
        .initial_backoff(Duration::from_millis(10))
        .max_backoff(Duration::from_millis(50))
        .no_max_elapsed()
}

fn builder(server: &MockNatsServer) -> NatsClientBuilder {
    NatsClient::builder("127.0.0.1", server.port())
        .reconnect_policy(fast_reconnect())
        .timeouts(NatsTimeouts::new().request(Duration::from_secs(2)))
}

fn nats_error(err: &NetError) -> Option<&NatsError> {
    err.as_nats()
}

#[tokio::test]
async fn publish_subscribe_and_wildcards() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = builder(&server).name("tests").connect().await?;
    assert_eq!(nats.server_info().max_payload(), 1024 * 1024);
    let mut one = nats.subscribe("statutes.*").await?;
    let mut all = nats.subscribe("statutes.>").await?;
    nats.publish("statutes.enacted", b"1").await?;
    nats.publish("statutes.civil.amended", b"2").await?;
    let mut headers = Headers::new();
    headers.insert("Legalis-Version", "3");
    nats.publish_with("statutes.repealed", None, Some(&headers), b"3")
        .await?;

    let m = tokio::time::timeout(WAIT, one.next())
        .await?
        .ok_or("closed")?;
    assert_eq!((m.subject(), m.payload()), ("statutes.enacted", &b"1"[..]));
    let m = tokio::time::timeout(WAIT, one.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.subject(), "statutes.repealed");
    assert_eq!(
        m.headers().and_then(|h| h.get("legalis-version")),
        Some("3")
    );
    let mut seen = Vec::new();
    for _ in 0..3 {
        let m = tokio::time::timeout(WAIT, all.next())
            .await?
            .ok_or("closed")?;
        seen.push(m.subject().to_string());
    }
    assert_eq!(
        seen,
        [
            "statutes.enacted",
            "statutes.civil.amended",
            "statutes.repealed"
        ]
    );
    assert_eq!(server.connects()[0]["name"], "tests");

    // Dropping a subscription unsubscribes it.
    let before = server.subscription_count();
    drop(one);
    nats.flush().await?;
    assert_eq!(server.subscription_count(), before - 1);

    // Invalid subjects never reach the wire.
    for bad in ["", "a..b", "a b", "a.*", "a\r\nPUB x 1"] {
        let err = nats.publish(bad, b"x").await.err().ok_or("accepted")?;
        assert!(
            matches!(nats_error(&err), Some(NatsError::InvalidRequest { .. })),
            "{bad:?}"
        );
    }
    assert!(nats.subscribe("a.>.b").await.is_err());
    assert!(nats.queue_subscribe("a", "bad group").await.is_err());
    let mut bad_header = Headers::new();
    bad_header.insert("X", "a\r\nPUB evil 1");
    assert!(
        nats.publish_with("a", None, Some(&bad_header), b"")
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn queue_groups_share_the_work() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = builder(&server).connect().await?;
    let mut first = nats.queue_subscribe("jobs", "workers").await?;
    let mut second = nats.queue_subscribe("jobs", "workers").await?;
    for i in 0..10 {
        nats.publish("jobs", format!("{i}")).await?;
    }
    nats.flush().await?;
    let mut counts = [0, 0];
    for (i, sub) in [&mut first, &mut second].into_iter().enumerate() {
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(200), sub.next()).await {
            counts[i] += 1;
        }
    }
    assert_eq!(counts[0] + counts[1], 10);
    assert!(counts[0] > 0 && counts[1] > 0, "{counts:?}");
    Ok(())
}

#[tokio::test]
async fn request_reply_no_responders_and_deadlines() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = builder(&server).connect().await?;
    let mut service = nats.subscribe("svc.upper").await?;
    let responder = nats.clone();
    tokio::spawn(async move {
        while let Some(request) = service.next().await {
            if let Some(reply) = request.reply() {
                let answer = String::from_utf8_lossy(request.payload()).to_uppercase();
                let _ = responder.publish(reply, answer).await;
            }
        }
    });
    for word in ["statute", "court"] {
        let answer = nats.request("svc.upper", word).await?;
        assert_eq!(answer.payload(), word.to_uppercase().as_bytes());
    }

    let err = nats
        .request("svc.nobody", b"?")
        .await
        .err()
        .ok_or("answered")?;
    assert!(
        matches!(nats_error(&err), Some(NatsError::NoResponders { subject, .. }) if subject == "svc.nobody"),
        "{err:?}"
    );

    let _silent = nats.subscribe("svc.silent").await?;
    let started = std::time::Instant::now();
    let err = nats
        .request_with("svc.silent", None, b"?", Duration::from_millis(150))
        .await
        .err()
        .ok_or("answered")?;
    assert!(err.is_timeout(), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(2));

    // Reply subjects are unguessable inbox subjects.
    let inbox = nats.new_inbox()?;
    assert!(inbox.starts_with("_INBOX.") && inbox.len() > 20);
    assert_ne!(inbox, nats.new_inbox()?);
    Ok(())
}

#[tokio::test]
async fn token_and_password_authentication() -> TestResult {
    let server = MockNatsServer::builder().token("s3cr3t-token").start()?;
    // Never in clear text unless allowed.
    let err = builder(&server)
        .token("s3cr3t-token")?
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(matches!(nats_error(&err), Some(NatsError::AuthRequiresTls)));
    let nats = builder(&server)
        .token("s3cr3t-token")?
        .allow_auth_without_tls(true)
        .connect()
        .await?;
    nats.flush().await?;
    let err = builder(&server)
        .token("wrong")?
        .allow_auth_without_tls(true)
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(
        nats_error(&err).is_some_and(NatsError::is_auth_failure),
        "{err:?}"
    );
    assert!(!format!("{err:?} {err}").contains("wrong"));
    assert!(!format!("{:?}", server.connects()).contains("s3cr3t"));

    let server = MockNatsServer::builder().user("registry", "pa55").start()?;
    let url = format!("nats://registry:pa55@127.0.0.1:{}", server.port());
    let nats = NatsClient::builder_from_url(&url)?
        .allow_auth_without_tls(true)
        .connect()
        .await?;
    nats.flush().await?;
    assert!(!format!("{nats:?}").contains("pa55"));
    let err = builder(&server)
        .user_password("registry", "nope")?
        .allow_auth_without_tls(true)
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(nats_error(&err).is_some_and(NatsError::is_auth_failure));
    let err = builder(&server).connect().await.err().ok_or("connected")?;
    assert!(nats_error(&err).is_some_and(NatsError::is_auth_failure));
    Ok(())
}

#[tokio::test]
async fn nkey_and_jwt_authentication_sign_the_nonce() -> TestResult {
    let seed = NkeySeed::user_from_bytes(&[42; 32])?;
    let server = MockNatsServer::builder().nkey(&seed.public_key()).start()?;
    // A signature is not a secret: no TLS needed.
    let nats = builder(&server).nkey(seed.clone()).connect().await?;
    nats.flush().await?;
    let connect = &server.connects()[0];
    assert_eq!(connect["nkey"], seed.public_key().as_str());
    assert!(!connect.to_string().contains(seed.to_text().as_str()));
    let other = NkeySeed::user_from_bytes(&[43; 32])?;
    let err = builder(&server)
        .nkey(other)
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(nats_error(&err).is_some_and(NatsError::is_auth_failure));

    let server = MockNatsServer::builder().jwt().start()?;
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!(
        "{{\"sub\":\"{}\",\"nats\":{{}}}}",
        seed.public_key()
    ));
    let jwt = format!("eyJ0eXAiOiJKV1QiLCJhbGciOiJlZDI1NTE5LW5rZXkifQ.{claims}.c2ln");
    let creds = format!(
        "-----BEGIN NATS USER JWT-----\n{jwt}\n------END NATS USER JWT------\n\n-----BEGIN USER NKEY SEED-----\n{}\n------END USER NKEY SEED------\n",
        seed.to_text().as_str()
    );
    let nats = builder(&server)
        .credentials(NatsCredentials::from_creds(&creds)?)
        .connect()
        .await?;
    nats.flush().await?;
    assert_eq!(server.connects()[0]["jwt"], jwt.as_str());
    let wrong = NatsCredentials::new(jwt, NkeySeed::user_from_bytes(&[1; 32])?)?;
    let err = builder(&server)
        .credentials(wrong)
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(nats_error(&err).is_some_and(NatsError::is_auth_failure));
    Ok(())
}

#[tokio::test]
async fn tls_upgrade_and_tls_first() -> TestResult {
    let pki = TestPki::generate()?;
    let server = MockNatsServer::builder().tls(&pki).user("u", "p").start()?;
    let nats = builder(&server)
        .tls(pki.tls_options())
        .server_name("localhost")
        .user_password("u", "p")?
        .connect()
        .await?;
    let mut sub = nats.subscribe("secure").await?;
    nats.publish("secure", b"over tls").await?;
    let m = tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.payload(), b"over tls");
    assert_eq!(nats.target(), format!("tls://127.0.0.1:{}", server.port()));
    // The hybrid post-quantum group is negotiated by default.
    let groups = server.tls_key_exchange_groups();
    assert!(
        !groups.is_empty() && groups.iter().all(|g| g.contains("MLKEM")),
        "{groups:?}"
    );

    // TLS required but not configured.
    let err = builder(&server).connect().await.err().ok_or("connected")?;
    assert!(
        matches!(nats_error(&err), Some(NatsError::TlsRequired)),
        "{err:?}"
    );
    // TLS configured but not offered: no fallback to plain text.
    let plain = MockNatsServer::start()?;
    let err = builder(&plain)
        .tls(pki.tls_options())
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(
        matches!(nats_error(&err), Some(NatsError::TlsUnavailable)),
        "{err:?}"
    );
    // An untrusted certificate fails the handshake.
    let other = TestPki::generate()?;
    let err = builder(&server)
        .tls(other.tls_options())
        .user_password("u", "p")?
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(nats_error(&err).is_none(), "{err:?}");

    let first = MockNatsServer::builder()
        .tls(&pki)
        .tls_first(true)
        .start()?;
    let nats = builder(&first)
        .tls(pki.tls_options())
        .tls_first(true)
        .connect()
        .await?;
    nats.flush().await?;
    Ok(())
}

#[tokio::test]
async fn limits_headers_and_permissions() -> TestResult {
    let server = MockNatsServer::builder()
        .max_payload(1024)
        .deny_publish("restricted.>")
        .start()?;
    let nats = builder(&server).connect().await?;
    let err = nats
        .publish("big", vec![0_u8; 2000])
        .await
        .err()
        .ok_or("sent")?;
    assert!(matches!(
        nats_error(&err),
        Some(NatsError::PayloadTooLarge {
            size: 2000,
            limit: 1024,
            ..
        })
    ));

    // A refused publish surfaces at the next flush; the connection stays.
    nats.publish("restricted.area", b"x").await?;
    let err = nats.flush().await.err().ok_or("flushed")?;
    assert!(
        matches!(
            nats_error(&err),
            Some(NatsError::PermissionViolation { .. })
        ),
        "{err:?}"
    );
    nats.publish("open", b"x").await?;
    nats.flush().await?;
    assert_eq!(nats.stats().reconnects(), 0);

    let old = MockNatsServer::builder().without_headers().start()?;
    let nats = builder(&old).connect().await?;
    let mut headers = Headers::new();
    headers.insert("A", "b");
    let err = nats
        .publish_with("x", None, Some(&headers), b"")
        .await
        .err()
        .ok_or("sent")?;
    assert!(matches!(
        nats_error(&err),
        Some(NatsError::HeadersUnsupported)
    ));
    Ok(())
}

#[tokio::test]
async fn reconnects_and_subscribes_again() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = builder(&server).connect().await?;
    let mut sub = nats.subscribe("laws.>").await?;
    let mut workers = nats.queue_subscribe("jobs", "w").await?;
    nats.publish("laws.a", b"before").await?;
    let m = tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.payload(), b"before");

    server.kill_connections();
    let event = tokio::time::timeout(WAIT, sub.next_event())
        .await?
        .ok_or("closed")?;
    assert_eq!(event, SubscriptionEvent::Reconnected);
    server.wait_for_subscribers("laws.>", 1, WAIT)?;
    server.wait_for_subscribers("jobs", 1, WAIT)?;
    nats.publish("laws.b", b"after").await?;
    let m = tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.payload(), b"after");
    nats.publish("jobs", b"j").await?;
    let m = tokio::time::timeout(WAIT, workers.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.payload(), b"j");
    assert_eq!(workers.reconnects(), 1);
    assert_eq!(nats.stats().reconnects(), 1);
    assert!(server.connections() >= 2);

    // Requests work on the new connection (the reply inbox is subscribed again).
    let mut echo = nats.subscribe("echo").await?;
    let responder = nats.clone();
    tokio::spawn(async move {
        while let Some(request) = echo.next().await {
            if let Some(reply) = request.reply() {
                let _ = responder.publish(reply, request.payload()).await;
            }
        }
    });
    assert_eq!(nats.request("echo", b"1").await?.payload(), b"1");
    server.kill_connections();
    tokio::time::sleep(Duration::from_millis(50)).await;
    server.wait_for_subscribers("echo", 1, WAIT)?;
    let answer = tokio::time::timeout(WAIT, async {
        loop {
            match nats.request("echo", b"2").await {
                Ok(m) => return Ok::<_, NetError>(m),
                Err(e)
                    if nats_error(&e)
                        .is_some_and(|n| matches!(n, NatsError::NoResponders { .. })) =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e),
            }
        }
    })
    .await??;
    assert_eq!(answer.payload(), b"2");
    Ok(())
}

#[tokio::test]
async fn an_unanswered_ping_replaces_the_connection() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = builder(&server)
        .ping_interval(Duration::from_millis(50), 2)
        .timeouts(NatsTimeouts::new().handshake(Duration::from_millis(200)))
        .connect()
        .await?;
    let mut sub = nats.subscribe("x").await?;
    server.ignore_pings(true);
    // The client gives up on the silent connection and connects again
    // (whose handshake needs a PONG too, so answer again from then on).
    let deadline = std::time::Instant::now() + WAIT;
    while server.connections() < 2 {
        assert!(std::time::Instant::now() < deadline, "no reconnect");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.ignore_pings(false);
    let event = tokio::time::timeout(WAIT, sub.next_event())
        .await?
        .ok_or("closed")?;
    assert_eq!(event, SubscriptionEvent::Reconnected);
    Ok(())
}

#[tokio::test]
async fn a_slow_subscriber_drops_and_counts() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = builder(&server).subscription_capacity(2).connect().await?;
    let mut sub = nats.subscribe("fast").await?;
    for i in 0..10 {
        nats.publish("fast", format!("{i}")).await?;
    }
    nats.flush().await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let event = tokio::time::timeout(WAIT, sub.next_event())
        .await?
        .ok_or("closed")?;
    assert_eq!(event, SubscriptionEvent::Dropped { count: 8 });
    assert_eq!(sub.dropped(), 8);
    assert_eq!(nats.stats().dropped(), 8);
    let m = tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.payload(), b"0");
    Ok(())
}

#[tokio::test]
async fn close_ends_subscriptions_and_refuses_work() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = builder(&server).connect().await?;
    let mut sub = nats.subscribe("x").await?;
    nats.close().await;
    assert!(nats.is_closed());
    assert!(tokio::time::timeout(WAIT, sub.next()).await?.is_none());
    let err = nats.publish("x", b"").await.err().ok_or("sent")?;
    assert!(matches!(nats_error(&err), Some(NatsError::Closed)));
    Ok(())
}

#[tokio::test]
async fn reconnection_gives_up_under_the_policy() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = NatsClient::builder("127.0.0.1", server.port())
        .reconnect_policy(
            RetryPolicy::new()
                .max_attempts(2)
                .initial_backoff(Duration::from_millis(5)),
        )
        .connect()
        .await?;
    let mut sub = nats.subscribe("x").await?;
    drop(server);
    assert!(tokio::time::timeout(WAIT, sub.next()).await?.is_none());
    assert!(nats.is_closed());
    Ok(())
}

/// A server that sends `INFO` and then `script`, recording nothing.
fn hostile(script: Vec<u8>) -> Result<(u16, std::thread::JoinHandle<()>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let handle = std::thread::spawn(move || {
        if let Ok((mut tcp, _)) = listener.accept() {
            let _ = tcp.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = tcp.write_all(b"INFO {\"max_payload\":1024,\"headers\":true}\r\n");
            let mut buf = [0_u8; 4096];
            let _ = tcp.read(&mut buf);
            let _ = tcp.write_all(b"PONG\r\n");
            let _ = tcp.write_all(&script);
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    Ok((port, handle))
}

#[tokio::test]
async fn hostile_servers_are_bounded() -> TestResult {
    // A message larger than max_payload ends the connection.
    let (port, handle) = hostile(b"MSG x 1 999999999\r\n".to_vec())?;
    let nats = NatsClient::builder("127.0.0.1", port)
        .reconnect_policy(RetryPolicy::no_retries())
        .connect()
        .await?;
    // The server sends the oversized message right after the PONG, so the
    // connection may already be gone when `subscribe` runs (it then reports
    // `Closed`); either way no message is delivered.
    match nats.subscribe("x").await {
        Ok(mut sub) => assert!(tokio::time::timeout(WAIT, sub.next()).await?.is_none()),
        Err(err) => assert!(
            matches!(nats_error(&err), Some(NatsError::Closed)),
            "{err:?}"
        ),
    }
    let _ = handle.join();

    // A first operation that is not INFO, or a malformed INFO, is refused.
    for first in [&b"PING\r\n"[..], b"INFO {not json\r\n", &[b'A'; 70_000][..]] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let bytes = first.to_vec();
        let handle = std::thread::spawn(move || {
            if let Ok((mut tcp, _)) = listener.accept() {
                let _ = tcp.write_all(&bytes);
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        let err = NatsClient::builder("127.0.0.1", port)
            .timeouts(NatsTimeouts::new().handshake(Duration::from_secs(1)))
            .connect()
            .await
            .err()
            .ok_or("connected")?;
        assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
        let _ = handle.join();
    }

    // A server that never answers CONNECT times out.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let handle = std::thread::spawn(move || {
        if let Ok((mut tcp, _)) = listener.accept() {
            let _ = tcp.write_all(b"INFO {}\r\n");
            std::thread::sleep(Duration::from_millis(600));
        }
    });
    let err = NatsClient::builder("127.0.0.1", port)
        .timeouts(NatsTimeouts::new().handshake(Duration::from_millis(200)))
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(err.is_timeout(), "{err:?}");
    let _ = handle.join();
    Ok(())
}
