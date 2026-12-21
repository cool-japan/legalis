//! Memcached text-protocol client against the stateful mock server.

use std::time::Duration;

use legalis_net::NetError;
use legalis_net::memcached::{
    CasOutcome, Expiry, MemcachedClient, MemcachedCredentials, MemcachedError, MemcachedTimeouts,
    StoreOptions,
};
use legalis_net::test_util::memcached::{MemcachedFault, MockMemcachedServer};
use legalis_net::test_util::{LineMatch, MockLineServer, TestPki};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PASSWORD: &str = "mc-SECRET-pw";

fn client(server: &MockMemcachedServer) -> Result<MemcachedClient, NetError> {
    MemcachedClient::builder("127.0.0.1", server.port())
        .timeouts(MemcachedTimeouts::uniform(Duration::from_secs(5)))
        .build()
}

fn memcached_error(err: &NetError) -> Option<&MemcachedError> {
    match err {
        NetError::Memcached(inner) => Some(inner),
        _ => None,
    }
}

#[tokio::test]
async fn storage_and_retrieval_commands() -> TestResult {
    let server = MockMemcachedServer::start()?;
    let mc = client(&server)?;

    assert_eq!(mc.get("missing").await?, None);
    mc.set("k", b"hello", StoreOptions::new().flags(7)).await?;
    let item = mc.get("k").await?.ok_or("stored")?;
    assert_eq!(item.value(), b"hello");
    assert_eq!(item.flags(), 7);
    assert_eq!(item.cas(), None);

    assert!(!mc.add("k", b"other", StoreOptions::new()).await?);
    assert!(mc.add("fresh", b"1", StoreOptions::new()).await?);
    assert!(mc.replace("k", b"replaced", StoreOptions::new()).await?);
    assert!(!mc.replace("nope", b"x", StoreOptions::new()).await?);
    assert!(mc.append("k", b"+tail").await?);
    assert!(mc.prepend("k", b"head+").await?);
    assert_eq!(
        mc.get("k").await?.ok_or("k")?.value(),
        b"head+replaced+tail"
    );

    // Binary-safe values, including CRLF inside the data block.
    let binary = b"line1\r\nEND\r\n\0\xff".to_vec();
    mc.set("bin", &binary, StoreOptions::new()).await?;
    assert_eq!(
        mc.get("bin").await?.ok_or("bin")?.value(),
        binary.as_slice()
    );

    let many = mc.get_multi(&["k", "fresh", "missing", "bin"]).await?;
    assert_eq!(many.len(), 3);
    assert_eq!(
        many.get("fresh").map(|i| i.value().to_vec()),
        Some(b"1".to_vec())
    );

    assert!(mc.delete("fresh").await?);
    assert!(!mc.delete("fresh").await?);
    assert!(mc.version().await?.starts_with("1.6"));
    mc.flush_all(None).await?;
    assert_eq!(mc.get("k").await?, None);
    Ok(())
}

#[tokio::test]
async fn compare_and_swap() -> TestResult {
    let server = MockMemcachedServer::start()?;
    let mc = client(&server)?;
    mc.set("doc", b"v1", StoreOptions::new()).await?;
    let first = mc.gets("doc").await?.ok_or("doc")?;
    let token = first.cas().ok_or("cas token")?;
    assert_eq!(
        mc.cas("doc", b"v2", token, StoreOptions::new()).await?,
        CasOutcome::Stored
    );
    // The token is now stale.
    assert_eq!(
        mc.cas("doc", b"v3", token, StoreOptions::new()).await?,
        CasOutcome::Exists
    );
    assert_eq!(
        mc.cas("gone", b"v", token, StoreOptions::new()).await?,
        CasOutcome::NotFound
    );
    let multi = mc.gets_multi(&["doc"]).await?;
    assert!(
        multi
            .get("doc")
            .and_then(|i| i.cas())
            .is_some_and(|c| c != token)
    );
    Ok(())
}

#[tokio::test]
async fn counters_and_expiry() -> TestResult {
    let server = MockMemcachedServer::start()?;
    let mc = client(&server)?;
    assert_eq!(mc.incr("hits", 1).await?, None);
    mc.set("hits", b"10", StoreOptions::new()).await?;
    assert_eq!(mc.incr("hits", 5).await?, Some(15));
    assert_eq!(mc.decr("hits", 100).await?, Some(0), "decr floors at zero");

    mc.set("text", b"abc", StoreOptions::new()).await?;
    let err = mc.incr("text", 1).await.err().ok_or("non-numeric")?;
    assert!(
        matches!(
            memcached_error(&err),
            Some(MemcachedError::ClientError { .. })
        ),
        "{err:?}"
    );

    mc.set(
        "short",
        b"x",
        StoreOptions::new().expiry(Expiry::After(Duration::from_secs(60))),
    )
    .await?;
    server.advance(Duration::from_secs(61));
    assert_eq!(mc.get("short").await?, None);

    mc.set("touched", b"x", StoreOptions::new()).await?;
    assert!(
        mc.touch("touched", Expiry::After(Duration::from_secs(10)))
            .await?
    );
    assert!(!mc.touch("absent", Expiry::Never).await?);
    server.advance(Duration::from_secs(11));
    assert_eq!(mc.get("touched").await?, None);

    // More than 30 days must be sent as an absolute time.
    mc.set(
        "long",
        b"x",
        StoreOptions::new().expiry(Expiry::After(Duration::from_secs(40 * 86_400))),
    )
    .await?;
    server.advance(Duration::from_secs(39 * 86_400));
    assert!(mc.get("long").await?.is_some());
    server.advance(Duration::from_secs(2 * 86_400));
    assert_eq!(mc.get("long").await?, None);
    Ok(())
}

#[tokio::test]
async fn keys_cannot_inject_commands_and_values_are_capped() -> TestResult {
    let server = MockMemcachedServer::start()?;
    let mc = MemcachedClient::builder("127.0.0.1", server.port())
        .max_value_size(16)
        .build()?;
    for bad in [
        "",
        "has space",
        "line\r\nflush_all",
        "tab\tkey",
        "nul\0",
        "del\u{7f}",
    ] {
        let err = mc.get(bad).await.err().ok_or("must refuse")?;
        assert!(
            matches!(
                memcached_error(&err),
                Some(MemcachedError::InvalidKey { .. })
            ),
            "{bad:?}: {err:?}"
        );
    }
    let long = "k".repeat(251);
    assert!(mc.set(&long, b"x", StoreOptions::new()).await.is_err());
    assert!(
        mc.set(&"k".repeat(250), b"x", StoreOptions::new())
            .await
            .is_ok()
    );
    let err = mc
        .set("big", &[0_u8; 17], StoreOptions::new())
        .await
        .err()
        .ok_or("too large")?;
    assert!(matches!(
        memcached_error(&err),
        Some(MemcachedError::ValueTooLarge {
            size: 17,
            limit: 16,
            ..
        })
    ));
    // Nothing that reached the server was a smuggled command.
    assert!(
        server
            .commands()
            .iter()
            .all(|c| !c.starts_with("flush_all"))
    );
    // A value announced above the cap is refused while reading too.
    let unlimited = client(&server)?;
    unlimited
        .set("wide", &[1_u8; 64], StoreOptions::new())
        .await?;
    let err = mc.get("wide").await.err().ok_or("over the cap")?;
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn authentication_success_and_failure() -> TestResult {
    let server = MockMemcachedServer::builder()
        .credentials("cacheuser", PASSWORD)
        .start()?;

    let anonymous = client(&server)?;
    let err = anonymous.get("k").await.err().ok_or("must need auth")?;
    assert!(
        matches!(
            memcached_error(&err),
            Some(MemcachedError::AuthenticationRequired)
        ),
        "{err:?}"
    );

    // Credentials over a connection without TLS are refused unless the
    // caller explicitly accepts sending them in clear text.
    let err = MemcachedClient::builder("127.0.0.1", server.port())
        .credentials(MemcachedCredentials::new("cacheuser", PASSWORD)?)
        .build()
        .err()
        .ok_or("clear-text credentials must be refused")?;
    assert_eq!(
        memcached_error(&err),
        Some(&MemcachedError::AuthRequiresTls),
        "{err:?}"
    );
    assert!(!format!("{err} {err:?}").contains(PASSWORD));

    let wrong = MemcachedClient::builder("127.0.0.1", server.port())
        .credentials(MemcachedCredentials::new("cacheuser", "wrong-password")?)
        .allow_auth_without_tls(true)
        .build()?;
    let err = wrong.get("k").await.err().ok_or("must fail")?;
    assert!(
        memcached_error(&err).is_some_and(MemcachedError::is_auth_failure),
        "{err:?}"
    );
    assert!(!format!("{err} {err:?} {wrong:?}").contains("wrong-password"));

    let right = MemcachedClient::builder("127.0.0.1", server.port())
        .credentials(MemcachedCredentials::new("cacheuser", PASSWORD)?)
        .allow_auth_without_tls(true)
        .build()?;
    right.set("k", b"v", StoreOptions::new()).await?;
    assert_eq!(right.get("k").await?.ok_or("k")?.value(), b"v");
    assert!(!format!("{right:?}").contains(PASSWORD));
    Ok(())
}

#[tokio::test]
async fn operation_timeout_and_recovery() -> TestResult {
    let server = MockMemcachedServer::builder()
        .fault(MemcachedFault::stall_on("get slow"))
        .start()?;
    let mc = MemcachedClient::builder("127.0.0.1", server.port())
        .timeouts(MemcachedTimeouts::uniform(Duration::from_millis(300)))
        .build()?;
    let err = mc.get("slow").await.err().ok_or("must time out")?;
    assert!(err.is_timeout(), "{err:?}");
    // The poisoned connection was dropped: a timed-out command never
    // leaves its half-read reply for the next one.
    let err = mc.get("slow").await.err().ok_or("must time out again")?;
    assert!(err.is_timeout(), "{err:?}");
    assert!(server.connections() >= 2, "a new connection per attempt");
    // Unrelated keys work on a fresh connection (generous limits, so a
    // busy machine cannot make this half flaky).
    let relaxed = client(&server)?;
    relaxed.set("fast", b"1", StoreOptions::new()).await?;
    assert_eq!(relaxed.get("fast").await?.ok_or("fast")?.value(), b"1");
    Ok(())
}

#[tokio::test]
async fn server_errors_are_typed() -> TestResult {
    let server = MockMemcachedServer::builder()
        .fault(MemcachedFault::reply_to(
            "set",
            "SERVER_ERROR out of memory storing object",
        ))
        .start()?;
    let mc = client(&server)?;
    let err = mc
        .set("k", b"v", StoreOptions::new())
        .await
        .err()
        .ok_or("must fail")?;
    assert!(
        matches!(
            memcached_error(&err),
            Some(MemcachedError::ServerError { message, .. })
                if message == "out of memory storing object"
        ),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn malformed_replies_are_protocol_errors() -> TestResult {
    let server = MockMemcachedServer::builder()
        .fault(MemcachedFault::reply_to("get", "VALUE k notanumber 3"))
        .fault(MemcachedFault::reply_to("delete", "MAYBE"))
        .fault(MemcachedFault::reply_to("incr", "-5"))
        .start()?;
    let mc = client(&server)?;
    for result in [
        mc.get("k").await.map(|_| ()),
        mc.delete("k").await.map(|_| ()),
        mc.incr("k", 1).await.map(|_| ()),
    ] {
        let err = result.err().ok_or("must fail")?;
        assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
    }
    Ok(())
}

#[tokio::test]
async fn tls_connection_and_certificate_rejection() -> TestResult {
    let server = MockMemcachedServer::builder().tls().start()?;
    let mc = MemcachedClient::builder("localhost", server.port())
        .tls(server.tls_options().ok_or("TLS")?)
        .build()?;
    mc.set("k", b"secure", StoreOptions::new()).await?;
    assert_eq!(mc.get("k").await?.ok_or("k")?.value(), b"secure");

    let other = TestPki::generate()?;
    let untrusting = MemcachedClient::builder("localhost", server.port())
        .tls(other.tls_options())
        .build()?;
    let err = untrusting.get("k").await.err().ok_or("must reject")?;
    assert!(legalis_net::is_certificate_error(&err), "{err:?}");
    Ok(())
}

/// A hostile server repeating the `VALUE` block of a requested key is a
/// protocol error at the first repetition, so memory stays bounded by
/// requested keys x value limit.
#[tokio::test]
async fn repeated_value_blocks_are_refused() -> TestResult {
    let server = MockLineServer::builder()
        .expect(
            LineMatch::exact("get k"),
            ["VALUE k 0 1", "a", "VALUE k 0 1", "b", "END"],
        )
        .start()?;
    let port = server.addr().port();
    let mc = MemcachedClient::builder("127.0.0.1", port)
        .timeouts(MemcachedTimeouts::uniform(Duration::from_secs(5)))
        .build()?;
    let err = mc.get("k").await.err().ok_or("duplicate must fail")?;
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
    assert!(err.to_string().contains("more than once"), "{err}");
    Ok(())
}
