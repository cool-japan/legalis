//! Interoperability with a real Redis server (ignored by default).
//!
//! Set before `cargo nextest run --run-ignored all`:
//!
//! * `LEGALIS_TEST_REDIS_ADDR` — `host:port` of a server; with
//!   `LEGALIS_TEST_REDIS_USER` and `LEGALIS_TEST_REDIS_PASSWORD` for an ACL
//!   user allowed every command on keys `legalis:*` and every channel.
//! * `LEGALIS_TEST_REDIS_TLS_ADDR` and `LEGALIS_TEST_REDIS_CA_PEM` (a
//!   file) — a TLS port of a server (the same credentials apply).
//!
//! Each test skips (passes without checking anything) when its variables
//! are unset.
#![cfg(feature = "redis")]

use std::time::Duration;

use legalis_net::TlsOptions;
use legalis_net::redis::{
    Command, NegotiatedProtocol, Pipeline, Protocol, PubSubEvent, RedisClient, RedisClientBuilder,
    RedisCredentials, RedisError, ScanOptions, SetOptions, Ttl, Value, glob_escape,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn split(addr: &str) -> Result<(String, u16), Box<dyn std::error::Error>> {
    let (host, port) = addr.rsplit_once(':').ok_or("address without a port")?;
    Ok((host.to_string(), port.parse()?))
}

fn credentials() -> Result<Option<RedisCredentials>, legalis_net::NetError> {
    match (
        env("LEGALIS_TEST_REDIS_USER"),
        env("LEGALIS_TEST_REDIS_PASSWORD"),
    ) {
        (Some(user), Some(password)) => Ok(Some(RedisCredentials::user(user, password)?)),
        _ => Ok(None),
    }
}

fn builder(protocol: Protocol) -> Result<Option<RedisClientBuilder>, Box<dyn std::error::Error>> {
    let Some(addr) = env("LEGALIS_TEST_REDIS_ADDR") else {
        eprintln!("LEGALIS_TEST_REDIS_ADDR is not set; skipping");
        return Ok(None);
    };
    let (host, port) = split(&addr)?;
    let mut builder = RedisClient::builder(host, port).protocol(protocol);
    if let Some(c) = credentials()? {
        builder = builder.credentials(c).allow_auth_without_tls(true);
    }
    Ok(Some(builder))
}

fn prefix() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("legalis:{nanos:x}:")
}

#[tokio::test]
#[ignore = "needs a Redis server: set LEGALIS_TEST_REDIS_ADDR"]
async fn commands_against_redis() -> TestResult {
    for protocol in [Protocol::Resp2, Protocol::Resp3] {
        let Some(builder) = builder(protocol)? else {
            return Ok(());
        };
        let redis = builder.client_name("legalis-interop").build()?;
        let negotiated = redis.protocol().await?;
        eprintln!("{protocol:?} negotiated {negotiated:?}");
        assert_eq!(
            negotiated,
            if protocol == Protocol::Resp3 {
                NegotiatedProtocol::Resp3
            } else {
                NegotiatedProtocol::Resp2
            }
        );
        let p = prefix();
        let key = format!("{p}k");
        assert!(
            redis
                .set(
                    &key,
                    b"v\r\n\0binary",
                    SetOptions::new().ex(Duration::from_secs(60))
                )
                .await?
        );
        assert_eq!(
            redis.get(&key).await?.as_deref(),
            Some(&b"v\r\n\0binary"[..])
        );
        assert!(!redis.set(&key, b"x", SetOptions::new().nx()).await?);
        assert!(
            matches!(redis.ttl(&key).await?, Ttl::Remaining(d) if d <= Duration::from_secs(60))
        );
        assert_eq!(redis.incr(&format!("{p}n")).await?, 1);
        assert_eq!(redis.incr_by(&format!("{p}n"), 41).await?, 42);
        redis
            .mset(&[
                (format!("{p}a"), b"1".to_vec()),
                (format!("{p}b"), b"2".to_vec()),
            ])
            .await?;
        let got = redis
            .mget(&[format!("{p}a"), format!("{p}missing"), format!("{p}b")])
            .await?;
        assert_eq!(got, [Some(b"1".to_vec()), None, Some(b"2".to_vec())]);
        let hash = format!("{p}h");
        redis
            .hset(&hash, &[("f1", b"a".to_vec()), ("f2", b"b".to_vec())])
            .await?;
        assert_eq!(redis.hget(&hash, "f1").await?.as_deref(), Some(&b"a"[..]));
        assert_eq!(redis.hgetall(&hash).await?.len(), 2);
        assert_eq!(redis.hincr_by(&hash, "c", 5).await?, 5);
        let keys = redis
            .scan_all(
                &ScanOptions::new()
                    .pattern(format!("{}*", glob_escape(&p)))
                    .count(100),
                1000,
            )
            .await?;
        assert_eq!(keys.len(), 5, "{keys:?}");
        assert_eq!(
            redis.exists(&[key.clone(), format!("{p}missing")]).await?,
            1
        );
        assert!(redis.expire(&key, Duration::from_secs(5)).await?);

        // Errors are per command in a pipeline.
        let replies = redis
            .pipeline(
                &Pipeline::new()
                    .add(Command::new("GET").arg(&key))
                    .add(Command::new("HGET").arg(&key).arg("f"))
                    .add(Command::new("PING")),
            )
            .await?;
        assert!(
            matches!(&replies[1], Err(e) if e.code() == "WRONGTYPE"),
            "{replies:?}"
        );
        assert_eq!(
            replies[2].as_ref().ok().and_then(Value::as_str),
            Some("PONG")
        );
        let err = redis
            .call(Command::new("HGET").arg(&key).arg("f"))
            .await
            .err()
            .ok_or("no error")?;
        assert!(
            matches!(err.as_redis(), Some(RedisError::Server(e)) if e.code() == "WRONGTYPE"),
            "{err:?}"
        );

        let all: Vec<String> = keys
            .iter()
            .map(|k| String::from_utf8_lossy(k).into_owned())
            .collect();
        assert_eq!(redis.del(&all).await?, 5);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Redis server: set LEGALIS_TEST_REDIS_ADDR"]
async fn pubsub_against_redis() -> TestResult {
    for protocol in [Protocol::Resp2, Protocol::Resp3] {
        let Some(builder) = builder(protocol)? else {
            return Ok(());
        };
        let redis = builder.build()?;
        let p = prefix();
        let mut subscriber = redis.subscriber();
        subscriber.subscribe(&[format!("{p}events")]).await?;
        subscriber
            .psubscribe(&[format!("{}*", glob_escape(&format!("{p}court.")))])
            .await?;
        assert_eq!(redis.publish(&format!("{p}events"), b"enacted").await?, 1);
        assert_eq!(
            redis.publish(&format!("{p}court.tokyo"), b"ruling").await?,
            1
        );
        for expected in [&b"enacted"[..], b"ruling"] {
            match tokio::time::timeout(WAIT, subscriber.next()).await?? {
                PubSubEvent::Message(m) => assert_eq!(m.payload(), expected),
                other => return Err(format!("unexpected {other:?}").into()),
            }
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Redis server with an ACL user: set LEGALIS_TEST_REDIS_ADDR, _USER and _PASSWORD"]
async fn acl_authentication_against_redis() -> TestResult {
    let (Some(addr), Some(user)) = (
        env("LEGALIS_TEST_REDIS_ADDR"),
        env("LEGALIS_TEST_REDIS_USER"),
    ) else {
        eprintln!("LEGALIS_TEST_REDIS_ADDR / _USER are not set; skipping");
        return Ok(());
    };
    let (host, port) = split(&addr)?;
    for protocol in [Protocol::Resp2, Protocol::Resp3] {
        let err = RedisClient::builder(host.clone(), port)
            .protocol(protocol)
            .credentials(RedisCredentials::user(user.clone(), "wrong-password")?)
            .allow_auth_without_tls(true)
            .build()?
            .get("legalis:x")
            .await
            .err()
            .ok_or("authenticated")?;
        assert!(
            err.as_redis().is_some_and(RedisError::is_auth_failure),
            "{err:?}"
        );
        assert!(!format!("{err:?}").contains("wrong-password"));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Redis TLS port: set LEGALIS_TEST_REDIS_TLS_ADDR and LEGALIS_TEST_REDIS_CA_PEM"]
async fn tls_against_redis() -> TestResult {
    let (Some(addr), Some(ca)) = (
        env("LEGALIS_TEST_REDIS_TLS_ADDR"),
        env("LEGALIS_TEST_REDIS_CA_PEM"),
    ) else {
        eprintln!("LEGALIS_TEST_REDIS_TLS_ADDR / LEGALIS_TEST_REDIS_CA_PEM are not set; skipping");
        return Ok(());
    };
    let (host, port) = split(&addr)?;
    let tls = TlsOptions::new().add_root_certificates_pem(&std::fs::read(ca)?)?;
    let mut builder = RedisClient::builder(host, port)
        .tls(tls)
        .server_name("localhost")
        .protocol(Protocol::PreferResp3);
    if let Some(c) = credentials()? {
        builder = builder.credentials(c);
    }
    let redis = builder.build()?;
    assert!(redis.target().starts_with("rediss://"));
    let key = format!("{}tls", prefix());
    redis
        .set(
            &key,
            b"over tls",
            SetOptions::new().px(Duration::from_secs(30)),
        )
        .await?;
    assert_eq!(redis.get(&key).await?.as_deref(), Some(&b"over tls"[..]));
    assert_eq!(redis.del(&[key]).await?, 1);
    Ok(())
}
