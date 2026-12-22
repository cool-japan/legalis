//! Interoperability with a real Consul agent.
//!
//! ```text
//! docker run --rm -d --name legalis-2c-consul -p 127.0.0.1::8500 \
//!     [-v acl.hcl:/consul/config/acl.hcl:ro] hashicorp/consul agent -dev -client 0.0.0.0
//! LEGALIS_TEST_CONSUL_ADDR=http://127.0.0.1:<port> [LEGALIS_TEST_CONSUL_TOKEN=<management token>] \
//!     cargo nextest run -p legalis-net --features consul --test consul_interop --run-ignored all
//! ```
//!
//! Skips cleanly when `LEGALIS_TEST_CONSUL_ADDR` is unset. With
//! `LEGALIS_TEST_CONSUL_TOKEN` (an agent with ACLs, default policy deny) it
//! also checks that requests without the token are refused. Such an agent
//! needs an agent token too (`acl { tokens { agent = ... } }`), or its
//! anti-entropy sync cannot remove deregistered services from the catalog.
#![cfg(feature = "consul")]

use std::time::{Duration, Instant};

use legalis_net::HttpClientOptions;
use legalis_net::consul::{
    AgentCheck, CheckStatus, ConsulClient, ConsulError, KvWrite, QueryOptions, ServiceRegistration,
};

fn settings() -> Option<(String, Option<String>)> {
    let Ok(addr) = std::env::var("LEGALIS_TEST_CONSUL_ADDR") else {
        eprintln!("LEGALIS_TEST_CONSUL_ADDR is not set; skipping");
        return None;
    };
    Some((addr, std::env::var("LEGALIS_TEST_CONSUL_TOKEN").ok()))
}

fn client(addr: &str, token: Option<&str>) -> Result<ConsulClient, legalis_net::NetError> {
    let mut builder = ConsulClient::builder(addr)
        .allow_plain_http(true)
        .http_options(HttpClientOptions::new().no_proxy());
    if let Some(token) = token {
        builder = builder.token(token);
    }
    builder.build()
}

#[tokio::test]
#[ignore = "needs a Consul agent (LEGALIS_TEST_CONSUL_ADDR)"]
async fn agent_discovery_watch_and_kv() -> Result<(), Box<dyn std::error::Error>> {
    let Some((addr, token)) = settings() else {
        return Ok(());
    };
    let consul = client(&addr, token.as_deref())?;
    if token.is_some() {
        let anonymous = client(&addr, None)?;
        let err = anonymous
            .kv_put("legalis/denied", b"x", &KvWrite::new())
            .await;
        assert!(
            matches!(
                err.as_ref().map_err(|e| e.as_consul()),
                Err(Some(ConsulError::AccessDenied { .. }))
            ),
            "{err:?}"
        );
        eprintln!("anonymous write refused: {err:?}");
    }

    let suffix = format!("{:x}", std::process::id());
    let name = format!("legalis-statutes-{suffix}");
    let id = format!("{name}-1");
    consul
        .register_service(
            &ServiceRegistration::new(&name)
                .id(&id)
                .tag("v1")
                .address("10.1.2.3")
                .port(8443)
                .meta("version", "1")
                .check(AgentCheck::ttl(Duration::from_secs(60)).name("ttl")),
        )
        .await?;
    // A TTL check starts critical.
    let first = consul
        .health_service(&name, true, &[], &QueryOptions::new())
        .await?;
    assert!(first.value().is_empty());
    let index = first.meta().index().ok_or("no index")?;
    assert!(first.meta().known_leader());

    let mut watch = consul.watch_health_with(
        &name,
        true,
        &["v1"],
        QueryOptions::new(),
        Duration::from_secs(5),
    )?;
    let initial = tokio::time::timeout(Duration::from_secs(20), watch.next()).await??;
    assert!(initial.is_empty());

    // A blocking query released by the check turning passing.
    let writer = client(&addr, token.as_deref())?;
    let check_id = format!("service:{id}");
    let flip = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        writer
            .update_ttl_check(&check_id, &CheckStatus::Passing, "ready")
            .await
    });
    let started = Instant::now();
    let blocked = consul
        .health_service(
            &name,
            true,
            &[],
            &QueryOptions::new().blocking(index, Duration::from_secs(20)),
        )
        .await?;
    flip.await??;
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(blocked.meta().index().is_some_and(|i| i > index));
    assert_eq!(blocked.value().len(), 1);
    let entry = &blocked.value()[0];
    assert_eq!((entry.address(), entry.port()), ("10.1.2.3", 8443));
    assert_eq!(
        entry.service().meta().get("version").map(String::as_str),
        Some("1")
    );

    let up = tokio::time::timeout(Duration::from_secs(20), watch.next()).await??;
    assert_eq!(up.len(), 1);

    let services = consul.catalog_services(&QueryOptions::new()).await?;
    assert_eq!(services.value().get(&name), Some(&vec!["v1".to_string()]));
    assert_eq!(
        consul
            .catalog_service(&name, &QueryOptions::new())
            .await?
            .value()
            .len(),
        1
    );

    // KV with check-and-set.
    let key = format!("legalis/{suffix}/limit");
    assert!(
        consul
            .kv_put(&key, b"10", &KvWrite::new().cas(0).flags(5))
            .await?
    );
    assert!(!consul.kv_put(&key, b"11", &KvWrite::new().cas(0)).await?);
    let entry = consul
        .kv_get(&key, &QueryOptions::new())
        .await?
        .into_value()
        .ok_or("missing")?;
    assert_eq!((entry.value(), entry.flags()), (Some(&b"10"[..]), 5));
    assert!(
        !consul
            .kv_put(
                &key,
                b"12",
                &KvWrite::new().cas(entry.modify_index() + 1000)
            )
            .await?
    );
    assert!(
        consul
            .kv_put(&key, b"12", &KvWrite::new().cas(entry.modify_index()))
            .await?
    );
    consul
        .kv_put(
            &format!("legalis/{suffix}/odd key+x"),
            b"odd",
            &KvWrite::new(),
        )
        .await?;
    let odd = consul
        .kv_get(&format!("legalis/{suffix}/odd key+x"), &QueryOptions::new())
        .await?;
    assert_eq!(
        odd.value().as_ref().and_then(|e| e.value()),
        Some(&b"odd"[..])
    );
    let listed = consul
        .kv_list(&format!("legalis/{suffix}/"), &QueryOptions::new())
        .await?;
    assert_eq!(listed.value().len(), 2);
    let folders = consul.kv_keys("legalis/", Some('/')).await?;
    assert!(folders.contains(&format!("legalis/{suffix}/")));
    let current = consul
        .kv_get(&key, &QueryOptions::new())
        .await?
        .into_value()
        .ok_or("missing")?;
    assert!(
        !consul
            .kv_delete(&key, Some(current.modify_index() + 1000))
            .await?
    );
    assert!(consul.kv_delete(&key, Some(current.modify_index())).await?);
    consul.kv_delete_tree(&format!("legalis/{suffix}/")).await?;
    assert!(
        consul
            .kv_get(&key, &QueryOptions::new())
            .await?
            .value()
            .is_none()
    );

    consul.deregister_service(&id).await?;
    let err = consul.deregister_service(&id).await;
    eprintln!("deregistering twice: {err:?}");
    assert!(err.is_err());
    let gone = tokio::time::timeout(Duration::from_secs(20), watch.next()).await??;
    assert!(gone.is_empty());
    Ok(())
}
