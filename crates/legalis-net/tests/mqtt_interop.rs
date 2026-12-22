//! Interoperability with Eclipse Mosquitto (ignored by default), for MQTT
//! 3.1.1 and 5.0.
//!
//! Set before `cargo nextest run --run-ignored all`:
//!
//! * `LEGALIS_TEST_MQTT_ADDR` — `host:port` of a plain listener allowing
//!   anonymous clients, persistent sessions and retained messages.
//! * `LEGALIS_TEST_MQTT_TLS_ADDR` and `LEGALIS_TEST_MQTT_CA_PEM` (a file)
//!   — a TLS listener whose certificate is valid for `localhost`; with
//!   `LEGALIS_TEST_MQTT_USER` and `LEGALIS_TEST_MQTT_PASSWORD` when it
//!   requires a password.
//!
//! Each test skips (passes without checking anything) when its variables
//! are unset.
#![cfg(feature = "mqtt")]

use std::time::Duration;

use legalis_net::TlsOptions;
use legalis_net::mqtt::{
    MessageProperties, MqttClient, MqttClientBuilder, MqttEvent, MqttMessage, MqttSubscription,
    ProtocolVersion, PublishOptions, QoS, ReasonCode, Will,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);
const VERSIONS: [ProtocolVersion; 2] = [ProtocolVersion::V311, ProtocolVersion::V5];

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn split(addr: &str) -> Result<(String, u16), Box<dyn std::error::Error>> {
    let (host, port) = addr.rsplit_once(':').ok_or("address without a port")?;
    Ok((host.to_string(), port.parse()?))
}

fn suffix() -> String {
    format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )
}

fn builder(
    version: ProtocolVersion,
) -> Result<Option<MqttClientBuilder>, Box<dyn std::error::Error>> {
    let Some(addr) = env("LEGALIS_TEST_MQTT_ADDR") else {
        eprintln!("LEGALIS_TEST_MQTT_ADDR is not set; skipping");
        return Ok(None);
    };
    let (host, port) = split(&addr)?;
    Ok(Some(MqttClient::builder(host, port).version(version)))
}

async fn next(sub: &mut MqttSubscription) -> Result<MqttMessage, Box<dyn std::error::Error>> {
    Ok(tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?)
}

#[tokio::test]
#[ignore = "needs Mosquitto: set LEGALIS_TEST_MQTT_ADDR"]
async fn publish_subscribe_and_retain_against_mosquitto() -> TestResult {
    for version in VERSIONS {
        let Some(builder) = builder(version)? else {
            return Ok(());
        };
        let base = format!("legalis/{}/{version:?}", suffix());
        let mqtt = builder.clone().connect().await?;
        eprintln!("{version:?}: {:?}", mqtt.broker_info());
        let mut all = mqtt
            .subscribe(&format!("{base}/#"), QoS::ExactlyOnce)
            .await?;
        assert_eq!(all.granted_qos(), QoS::ExactlyOnce);
        for (i, qos) in [QoS::AtMostOnce, QoS::AtLeastOnce, QoS::ExactlyOnce]
            .into_iter()
            .enumerate()
        {
            mqtt.publish(&format!("{base}/s/{i}"), format!("{i}"), qos)
                .await?;
        }
        for i in 0..3 {
            let m = next(&mut all).await?;
            assert_eq!(m.topic(), format!("{base}/s/{i}"));
            assert_eq!(m.payload(), format!("{i}").as_bytes());
        }

        // Retained message for a late subscriber, then cleared.
        let topic = format!("{base}/status");
        mqtt.publish_with(
            &topic,
            b"online",
            PublishOptions::new(QoS::AtLeastOnce).retain(true),
        )
        .await?;
        let late = builder.clone().connect().await?;
        let mut status = late.subscribe(&topic, QoS::AtLeastOnce).await?;
        let m = next(&mut status).await?;
        assert!(m.is_retained());
        assert_eq!(m.payload(), b"online");
        mqtt.publish_with(
            &topic,
            b"",
            PublishOptions::new(QoS::AtLeastOnce).retain(true),
        )
        .await?;

        if version == ProtocolVersion::V5 {
            let mut props = mqtt
                .subscribe(&format!("{base}/p"), QoS::AtLeastOnce)
                .await?;
            let properties = MessageProperties::new()
                .content_type("application/json")
                .correlation_data(b"c-1".to_vec())
                .user_property("schema", "v2");
            mqtt.publish_with(
                &format!("{base}/p"),
                b"{}",
                PublishOptions::new(QoS::AtLeastOnce).properties(properties),
            )
            .await?;
            let m = next(&mut props).await?;
            assert_eq!(
                m.properties().content_type_value(),
                Some("application/json")
            );
            assert_eq!(m.properties().correlation_data_value(), Some(&b"c-1"[..]));
            assert_eq!(
                m.properties().user_properties(),
                [("schema".to_string(), "v2".to_string())]
            );
        }
        late.disconnect().await;
        mqtt.disconnect().await;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs Mosquitto: set LEGALIS_TEST_MQTT_ADDR"]
async fn persistent_sessions_resume_against_mosquitto() -> TestResult {
    for version in VERSIONS {
        let Some(builder) = builder(version)? else {
            return Ok(());
        };
        let id = format!("legalis-{}", suffix());
        let topic = format!("legalis/{id}/queued");
        let persistent = || {
            let b = builder.clone().client_id(id.clone()).clean_start(false);
            match version {
                ProtocolVersion::V5 => b.session_expiry(Duration::from_secs(300)),
                _ => b,
            }
        };
        let first = persistent().connect().await?;
        let sub = first.subscribe(&topic, QoS::AtLeastOnce).await?;
        // Keep the broker-side subscription: disconnect before dropping.
        first.disconnect().await;
        drop(sub);
        let publisher = builder.clone().connect().await?;
        publisher
            .publish(&topic, b"while away", QoS::AtLeastOnce)
            .await?;
        publisher.disconnect().await;

        let again = persistent().connect().await?;
        assert!(again.broker_info().session_present(), "{version:?}");
        let mut sub = again.subscribe(&topic, QoS::AtLeastOnce).await?;
        assert_eq!(next(&mut sub).await?.payload(), b"while away");
        // End the session so the broker does not keep it.
        again.disconnect().await;
        let clean = builder
            .clone()
            .client_id(id.clone())
            .clean_start(true)
            .connect()
            .await?;
        clean.disconnect().await;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs Mosquitto: set LEGALIS_TEST_MQTT_ADDR"]
async fn wills_against_mosquitto() -> TestResult {
    let Some(builder) = builder(ProtocolVersion::V5)? else {
        return Ok(());
    };
    let base = format!("legalis/{}/wills", suffix());
    let watcher = builder.clone().connect().await?;
    let mut wills = watcher
        .subscribe(&format!("{base}/#"), QoS::AtLeastOnce)
        .await?;
    let a = builder
        .clone()
        .will(Will::new(format!("{base}/a"), b"gone").qos(QoS::AtLeastOnce))
        .connect()
        .await?;
    a.disconnect_with(ReasonCode::WITH_WILL).await;
    let m = next(&mut wills).await?;
    assert_eq!(
        (m.topic(), m.payload()),
        (format!("{base}/a").as_str(), &b"gone"[..])
    );
    let b = builder
        .clone()
        .will(Will::new(format!("{base}/b"), b"gone"))
        .connect()
        .await?;
    b.disconnect().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(500), wills.next())
            .await
            .is_err()
    );
    // MQTT 3.1.1 has no DISCONNECT reason: a normal disconnect drops the will.
    let v3 = MqttClient::builder_from_url(&format!(
        "mqtt://{}",
        env("LEGALIS_TEST_MQTT_ADDR").ok_or("unset")?
    ))?
    .version(ProtocolVersion::V311)
    .will(Will::new(format!("{base}/c"), b"gone"))
    .connect()
    .await?;
    v3.disconnect().await;
    if let Ok(Some(MqttEvent::Message(m))) =
        tokio::time::timeout(Duration::from_millis(500), wills.next_event()).await
    {
        return Err(format!("unexpected will on {}", m.topic()).into());
    }
    watcher.disconnect().await;
    Ok(())
}

#[tokio::test]
#[ignore = "needs Mosquitto with TLS: set LEGALIS_TEST_MQTT_TLS_ADDR and LEGALIS_TEST_MQTT_CA_PEM"]
async fn tls_against_mosquitto() -> TestResult {
    let (Some(addr), Some(ca)) = (
        env("LEGALIS_TEST_MQTT_TLS_ADDR"),
        env("LEGALIS_TEST_MQTT_CA_PEM"),
    ) else {
        eprintln!("LEGALIS_TEST_MQTT_TLS_ADDR / LEGALIS_TEST_MQTT_CA_PEM are not set; skipping");
        return Ok(());
    };
    let (host, port) = split(&addr)?;
    let pem = std::fs::read(ca)?;
    for version in VERSIONS {
        let tls = TlsOptions::new().add_root_certificates_pem(&pem)?;
        let mut builder = MqttClient::builder(host.clone(), port)
            .version(version)
            .tls(tls)
            .server_name("localhost");
        if let (Some(user), Some(password)) = (
            env("LEGALIS_TEST_MQTT_USER"),
            env("LEGALIS_TEST_MQTT_PASSWORD"),
        ) {
            builder = builder.username(user).password(password);
        }
        let mqtt = builder.connect().await?;
        let topic = format!("legalis/{}/tls", suffix());
        let mut sub = mqtt.subscribe(&topic, QoS::AtLeastOnce).await?;
        mqtt.publish(&topic, b"secret", QoS::ExactlyOnce).await?;
        assert_eq!(next(&mut sub).await?.payload(), b"secret");
        mqtt.disconnect().await;
    }
    Ok(())
}
