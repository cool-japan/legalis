//! Interoperability with a real `nats-server` (ignored by default).
//!
//! Set before `cargo nextest run --run-ignored all`:
//!
//! * `LEGALIS_TEST_NATS_ADDR` — `host:port` of a server started with
//!   JetStream (`-js`); with `LEGALIS_TEST_NATS_USER` and
//!   `LEGALIS_TEST_NATS_PASSWORD` when it requires a password, and
//!   `LEGALIS_TEST_NATS_NKEY_SEED` for an NKey user it also accepts.
//! * `LEGALIS_TEST_NATS_TLS_ADDR` and `LEGALIS_TEST_NATS_CA_PEM` (a file)
//!   — a server requiring TLS, upgraded after `INFO`.
//!
//! Each test skips (passes without checking anything) when its variables
//! are unset.
#![cfg(feature = "nats")]

use std::time::Duration;

use legalis_net::TlsOptions;
use legalis_net::nats::jetstream::{ConsumerConfig, PublishOptions, StreamConfig};
use legalis_net::nats::{
    Headers, NatsClient, NatsClientBuilder, NatsError, NkeySeed, SubscriptionEvent,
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

fn builder() -> Result<Option<NatsClientBuilder>, Box<dyn std::error::Error>> {
    let Some(addr) = env("LEGALIS_TEST_NATS_ADDR") else {
        eprintln!("LEGALIS_TEST_NATS_ADDR is not set; skipping");
        return Ok(None);
    };
    let (host, port) = split(&addr)?;
    let mut builder = NatsClient::builder(host, port);
    if let (Some(user), Some(password)) = (
        env("LEGALIS_TEST_NATS_USER"),
        env("LEGALIS_TEST_NATS_PASSWORD"),
    ) {
        builder = builder
            .user_password(user, password)?
            .allow_auth_without_tls(true);
    }
    Ok(Some(builder))
}

fn suffix() -> String {
    format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )
}

#[tokio::test]
#[ignore = "needs a nats-server: set LEGALIS_TEST_NATS_ADDR"]
async fn core_protocol_against_nats_server() -> TestResult {
    let Some(builder) = builder()? else {
        return Ok(());
    };
    let nats = builder.clone().name("legalis-interop").connect().await?;
    let info = nats.server_info();
    eprintln!(
        "nats-server {} max_payload {} jetstream {}",
        info.version(),
        info.max_payload(),
        info.jetstream()
    );
    assert!(info.supports_headers());

    let base = format!("legalis.{}", suffix());
    let mut sub = nats.subscribe(&format!("{base}.*")).await?;
    let mut headers = Headers::new();
    headers.insert("Legalis-Trace", "abc");
    nats.publish_with(&format!("{base}.a"), None, Some(&headers), b"hello")
        .await?;
    let m = tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.payload(), b"hello");
    assert_eq!(
        m.headers().and_then(|h| h.get("legalis-trace")),
        Some("abc")
    );

    // Queue group: every message to exactly one member.
    let q = format!("{base}.jobs");
    let mut w1 = nats.queue_subscribe(&q, "workers").await?;
    let mut w2 = nats.queue_subscribe(&q, "workers").await?;
    nats.flush().await?;
    for i in 0..20 {
        nats.publish(&q, format!("{i}")).await?;
    }
    nats.flush().await?;
    let mut total = 0;
    for sub in [&mut w1, &mut w2] {
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(300), sub.next()).await {
            total += 1;
        }
    }
    assert_eq!(total, 20);

    // Request / reply and no responders.
    let svc = format!("{base}.echo");
    let mut service = nats.subscribe(&svc).await?;
    let responder = nats.clone();
    tokio::spawn(async move {
        while let Some(r) = service.next().await {
            if let Some(reply) = r.reply() {
                let _ = responder.publish(reply, r.payload()).await;
            }
        }
    });
    nats.flush().await?;
    assert_eq!(nats.request(&svc, b"ping").await?.payload(), b"ping");
    // (Not under `{base}.*`, which the first subscription still matches.)
    let err = nats
        .request(&format!("{base}-nobody"), b"?")
        .await
        .err()
        .ok_or("answered")?;
    assert!(
        matches!(err.as_nats(), Some(NatsError::NoResponders { .. })),
        "{err:?}"
    );

    // max_payload is enforced before sending.
    let too_big = vec![0_u8; usize::try_from(info.max_payload())? + 1];
    let err = nats.publish(&base, too_big).await.err().ok_or("sent")?;
    assert!(matches!(
        err.as_nats(),
        Some(NatsError::PayloadTooLarge { .. })
    ));
    nats.close().await;

    if let Some(seed) = env("LEGALIS_TEST_NATS_NKEY_SEED") {
        let (host, port) = split(&env("LEGALIS_TEST_NATS_ADDR").ok_or("addr")?)?;
        let nats = NatsClient::builder(host.clone(), port)
            .nkey(NkeySeed::from_text(&seed)?)
            .connect()
            .await?;
        nats.flush().await?;
        let err = NatsClient::builder(host, port)
            .nkey(NkeySeed::user_from_bytes(&[9; 32])?)
            .connect()
            .await
            .err()
            .ok_or("connected")?;
        assert!(
            err.as_nats().is_some_and(NatsError::is_auth_failure),
            "{err:?}"
        );
        eprintln!("NKey authentication accepted and an unknown key refused");
    }
    if env("LEGALIS_TEST_NATS_USER").is_some() {
        let (host, port) = split(&env("LEGALIS_TEST_NATS_ADDR").ok_or("addr")?)?;
        let err = NatsClient::builder(host, port)
            .user_password("legalis", "definitely-wrong")?
            .allow_auth_without_tls(true)
            .connect()
            .await
            .err()
            .ok_or("connected")?;
        assert!(
            err.as_nats().is_some_and(NatsError::is_auth_failure),
            "{err:?}"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs a nats-server with JetStream: set LEGALIS_TEST_NATS_ADDR"]
async fn jetstream_against_nats_server() -> TestResult {
    let Some(builder) = builder()? else {
        return Ok(());
    };
    let nats = builder.connect().await?;
    let js = nats.jetstream();
    let name = format!("LEGALIS_{}", suffix());
    let subject = format!("{}.events", name.to_lowercase());
    js.create_stream(&StreamConfig::new(name.as_str(), [format!("{subject}.>")]))
        .await?;
    let ack = js.publish(&format!("{subject}.a"), b"1").await?;
    assert_eq!(ack.sequence(), 1);
    let options = PublishOptions::new().message_id("legalis-dedup-1");
    assert!(
        !js.publish_with(&format!("{subject}.a"), options.clone(), b"2")
            .await?
            .is_duplicate()
    );
    assert!(
        js.publish_with(&format!("{subject}.a"), options, b"2")
            .await?
            .is_duplicate()
    );
    let err = js
        .publish_with(
            &format!("{subject}.a"),
            PublishOptions::new().expected_last_sequence(1),
            b"",
        )
        .await
        .err()
        .ok_or("accepted")?;
    assert!(
        matches!(
            err.as_nats(),
            Some(NatsError::JetStream {
                err_code: 10071,
                ..
            })
        ),
        "{err:?}"
    );

    let consumer = js
        .create_consumer(
            &name,
            &ConsumerConfig::durable("legalis").ack_wait(Duration::from_secs(1)),
        )
        .await?;
    let batch = consumer.fetch(10, Duration::from_millis(500)).await?;
    assert_eq!(batch.len(), 2);
    batch[0].ack_confirmed().await?;
    batch[1].nak().await?;
    let again = consumer.fetch(10, Duration::from_millis(500)).await?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].metadata().delivered(), 2);
    // Not acknowledged: redelivered after ack_wait.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let third = consumer.fetch(1, Duration::from_millis(500)).await?;
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].metadata().delivered(), 3);
    third[0].ack_confirmed().await?;
    assert!(
        consumer
            .fetch(5, Duration::from_millis(300))
            .await?
            .is_empty()
    );
    let info = consumer.info().await?;
    assert_eq!((info.ack_pending(), info.pending()), (0, 0));
    js.delete_consumer(&name, "legalis").await?;
    js.delete_stream(&name).await?;
    let err = js.stream_info(&name).await.err().ok_or("exists")?;
    assert!(
        matches!(err.as_nats(), Some(NatsError::JetStream { code: 404, .. })),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs a nats-server with TLS: set LEGALIS_TEST_NATS_TLS_ADDR and LEGALIS_TEST_NATS_CA_PEM"]
async fn tls_against_nats_server() -> TestResult {
    let (Some(addr), Some(ca)) = (
        env("LEGALIS_TEST_NATS_TLS_ADDR"),
        env("LEGALIS_TEST_NATS_CA_PEM"),
    ) else {
        eprintln!("LEGALIS_TEST_NATS_TLS_ADDR / LEGALIS_TEST_NATS_CA_PEM are not set; skipping");
        return Ok(());
    };
    let (host, port) = split(&addr)?;
    let tls = TlsOptions::new().add_root_certificates_pem(&std::fs::read(ca)?)?;
    let mut builder = NatsClient::builder(host.clone(), port)
        .tls(tls)
        .server_name("localhost");
    if let (Some(user), Some(password)) = (
        env("LEGALIS_TEST_NATS_USER"),
        env("LEGALIS_TEST_NATS_PASSWORD"),
    ) {
        builder = builder.user_password(user, password)?;
    }
    let nats = builder.connect().await?;
    let subject = format!("legalis.tls.{}", suffix());
    let mut sub = nats.subscribe(&subject).await?;
    nats.publish(&subject, b"secret").await?;
    match tokio::time::timeout(WAIT, sub.next_event())
        .await?
        .ok_or("closed")?
    {
        SubscriptionEvent::Message(m) => assert_eq!(m.payload(), b"secret"),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    // Without TLS the server's requirement is reported.
    let err = NatsClient::builder(host, port)
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(
        matches!(err.as_nats(), Some(NatsError::TlsRequired)),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs a nats-server with handshake_first TLS: set LEGALIS_TEST_NATS_TLS_FIRST_ADDR and LEGALIS_TEST_NATS_CA_PEM"]
async fn tls_first_against_nats_server() -> TestResult {
    let (Some(addr), Some(ca)) = (
        env("LEGALIS_TEST_NATS_TLS_FIRST_ADDR"),
        env("LEGALIS_TEST_NATS_CA_PEM"),
    ) else {
        eprintln!(
            "LEGALIS_TEST_NATS_TLS_FIRST_ADDR / LEGALIS_TEST_NATS_CA_PEM are not set; skipping"
        );
        return Ok(());
    };
    let (host, port) = split(&addr)?;
    let tls = TlsOptions::new().add_root_certificates_pem(&std::fs::read(ca)?)?;
    let nats = NatsClient::builder(host, port)
        .tls(tls)
        .tls_first(true)
        .server_name("localhost")
        .connect()
        .await?;
    let subject = format!("legalis.tlsfirst.{}", suffix());
    let mut sub = nats.subscribe(&subject).await?;
    nats.publish(&subject, b"first").await?;
    let m = tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?;
    assert_eq!(m.payload(), b"first");
    Ok(())
}
