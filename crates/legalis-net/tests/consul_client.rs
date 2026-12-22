//! Consul client against the in-process agent mock.
#![cfg(all(feature = "test-util", feature = "consul"))]

use std::time::{Duration, Instant};

use legalis_net::HttpClientOptions;
use legalis_net::NetError;
use legalis_net::consul::{
    AgentCheck, CheckStatus, ConsulClient, ConsulError, KvWrite, QueryOptions, ServiceRegistration,
};
use legalis_net::http::RetryPolicy;
use legalis_net::test_util::TestPki;
use legalis_net::test_util::consul::{MockConsul, MockConsulOptions};

fn client(agent: &MockConsul) -> Result<ConsulClient, NetError> {
    ConsulClient::builder(agent.address())
        .allow_plain_http(true)
        .http_options(agent.client_options())
        .retry_policy(
            RetryPolicy::new()
                .max_attempts(3)
                .initial_backoff(Duration::from_millis(1))
                .max_backoff(Duration::from_millis(5)),
        )
        .build()
}

fn consul_error(error: &NetError) -> Option<&ConsulError> {
    error.as_consul()
}

fn web(id: &str, port: u16) -> ServiceRegistration {
    ServiceRegistration::new("web")
        .id(id)
        .tag("v1")
        .address("10.0.0.1")
        .port(port)
        .meta("version", "1")
        .check(AgentCheck::ttl(Duration::from_secs(30)))
}

#[tokio::test]
async fn registration_health_and_catalog() -> Result<(), NetError> {
    let agent = MockConsul::start()?;
    let consul = client(&agent)?;
    consul.register_service(&web("web-1", 8080)).await?;
    consul.register_service(&web("web-2", 8081)).await?;
    // TTL checks start critical: nothing passes yet.
    let passing = consul
        .health_service("web", true, &[], &QueryOptions::new())
        .await?;
    assert!(passing.value().is_empty());
    assert!(passing.meta().index().is_some_and(|i| i > 0));
    assert!(passing.meta().known_leader());
    let all = consul
        .health_service("web", false, &[], &QueryOptions::new())
        .await?;
    assert_eq!(all.value().len(), 2);
    assert_eq!(all.value()[0].aggregated_status(), CheckStatus::Critical);

    consul
        .update_ttl_check("service:web-1", &CheckStatus::Passing, "ok")
        .await?;
    let passing = consul
        .health_service("web", true, &["v1"], &QueryOptions::new())
        .await?;
    assert_eq!(passing.value().len(), 1);
    let entry = &passing.value()[0];
    assert_eq!(entry.service().id(), "web-1");
    assert_eq!((entry.address(), entry.port()), ("10.0.0.1", 8080));
    assert_eq!(
        entry.service().meta().get("version").map(String::as_str),
        Some("1")
    );
    assert!(
        consul
            .health_service("web", true, &["v2"], &QueryOptions::new())
            .await?
            .value()
            .is_empty()
    );

    let services = consul.catalog_services(&QueryOptions::new()).await?;
    assert_eq!(services.value().get("web"), Some(&vec!["v1".to_string()]));
    assert_eq!(
        consul
            .catalog_service("web", &QueryOptions::new())
            .await?
            .value()
            .len(),
        2
    );

    consul.deregister_service("web-2").await?;
    assert_eq!(agent.service_ids(), vec!["web-1".to_string()]);
    let err = consul.deregister_service("web-2").await;
    assert!(matches!(
        err.as_ref().map_err(consul_error),
        Err(Some(ConsulError::NotFound { .. }))
    ));
    let err = consul
        .update_ttl_check("service:web-1", &CheckStatus::Maintenance, "")
        .await;
    assert!(matches!(
        err.as_ref().map_err(consul_error),
        Err(Some(ConsulError::InvalidRequest { .. }))
    ));
    let err = consul.register_service(&ServiceRegistration::new("")).await;
    assert!(matches!(
        err.as_ref().map_err(consul_error),
        Err(Some(ConsulError::InvalidRequest { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn blocking_queries_wait_for_changes() -> Result<(), NetError> {
    let agent = MockConsul::start()?;
    let consul = client(&agent)?;
    consul.register_service(&web("web-1", 8080)).await?;
    let first = consul
        .health_service("web", false, &[], &QueryOptions::new())
        .await?;
    let index = first.meta().index().unwrap_or_default();

    // Nothing changes: the query waits about `wait`.
    let started = Instant::now();
    let same = consul
        .health_service(
            "web",
            false,
            &[],
            &QueryOptions::new().blocking(index, Duration::from_millis(300)),
        )
        .await?;
    assert!(started.elapsed() >= Duration::from_millis(250));
    assert_eq!(same.meta().index(), Some(index));

    // A change during the wait releases it early.
    let writer = client(&agent)?;
    let change = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        writer
            .update_ttl_check("service:web-1", &CheckStatus::Passing, "up")
            .await
    });
    let started = Instant::now();
    let changed = consul
        .health_service(
            "web",
            true,
            &[],
            &QueryOptions::new().blocking(index, Duration::from_secs(10)),
        )
        .await?;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(changed.meta().index().is_some_and(|i| i > index));
    assert_eq!(changed.value().len(), 1);
    change
        .await
        .map_err(|e| NetError::not_configured(e.to_string()))??;
    Ok(())
}

#[tokio::test]
async fn watch_yields_each_change_and_handles_index_resets() -> Result<(), NetError> {
    let agent = MockConsul::start()?;
    let consul = client(&agent)?;
    consul.register_service(&web("web-1", 8080)).await?;
    let mut watch = consul.watch_health_with(
        "web",
        true,
        &[],
        QueryOptions::new(),
        Duration::from_secs(1),
    )?;
    let deadline = Duration::from_secs(10);

    let initial = tokio::time::timeout(deadline, watch.next())
        .await
        .map_err(|_| NetError::not_configured("timeout"))??;
    assert!(initial.is_empty());

    consul
        .update_ttl_check("service:web-1", &CheckStatus::Passing, "up")
        .await?;
    let up = tokio::time::timeout(deadline, watch.next())
        .await
        .map_err(|_| NetError::not_configured("timeout"))??;
    assert_eq!(up.len(), 1);

    // Unrelated writes raise the index but do not change the set: the
    // watch keeps waiting until a real change.
    consul.kv_put("unrelated", b"x", &KvWrite::new()).await?;
    let writer = client(&agent)?;
    let later = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        writer
            .register_service(&web("web-2", 8081).check(
                AgentCheck::ttl(Duration::from_secs(30)).initial_status(CheckStatus::Passing),
            ))
            .await
    });
    // web-2 has two TTL checks now (one passing, one critical): still not passing.
    let reg = later
        .await
        .map_err(|e| NetError::not_configured(e.to_string()));
    reg??;
    consul
        .update_ttl_check("service:web-2:1", &CheckStatus::Passing, "")
        .await?;
    let two = tokio::time::timeout(deadline, watch.next())
        .await
        .map_err(|_| NetError::not_configured("timeout"))??;
    assert_eq!(two.len(), 2);

    // The index goes backwards (snapshot restore): the watch resets and
    // still reports the next change.
    agent.set_index(1);
    consul.deregister_service("web-2").await?;
    let one = tokio::time::timeout(deadline, watch.next())
        .await
        .map_err(|_| NetError::not_configured("timeout"))??;
    assert_eq!(one.len(), 1);
    // The answer's index was below the watch's: it restarted from 0.
    assert_eq!(watch.index(), 0);
    consul
        .register_service(
            &web("web-3", 8082).check(
                AgentCheck::ttl(Duration::from_secs(30)).initial_status(CheckStatus::Passing),
            ),
        )
        .await?;
    consul
        .update_ttl_check("service:web-3:1", &CheckStatus::Passing, "")
        .await?;
    let back = tokio::time::timeout(deadline, watch.next())
        .await
        .map_err(|_| NetError::not_configured("timeout"))??;
    assert_eq!(back.len(), 2);
    assert!(watch.index() >= 1);
    Ok(())
}

#[tokio::test]
async fn kv_with_check_and_set() -> Result<(), NetError> {
    let agent = MockConsul::start()?;
    let consul = client(&agent)?;
    let none = consul
        .kv_get("config/web/limit", &QueryOptions::new())
        .await?;
    assert!(none.value().is_none());

    // cas=0: create only if absent.
    assert!(
        consul
            .kv_put("config/web/limit", b"10", &KvWrite::new().cas(0).flags(3))
            .await?
    );
    assert!(
        !consul
            .kv_put("config/web/limit", b"11", &KvWrite::new().cas(0))
            .await?
    );
    let entry = consul
        .kv_get("config/web/limit", &QueryOptions::new())
        .await?
        .into_value();
    let entry = entry.ok_or_else(|| NetError::not_configured("missing"))?;
    assert_eq!(entry.value(), Some(&b"10"[..]));
    assert_eq!(entry.flags(), 3);
    assert!(!format!("{entry:?}").contains("10\""));

    // A stale index loses; the current one wins.
    assert!(
        !consul
            .kv_put(
                "config/web/limit",
                b"12",
                &KvWrite::new().cas(entry.modify_index() - 1)
            )
            .await?
    );
    assert!(
        consul
            .kv_put(
                "config/web/limit",
                b"12",
                &KvWrite::new().cas(entry.modify_index())
            )
            .await?
    );

    consul
        .kv_put("config/web/name", "статут".as_bytes(), &KvWrite::new())
        .await?;
    consul
        .kv_put("config/api/name", b"api", &KvWrite::new())
        .await?;
    consul
        .kv_put("config/with space/x+y", b"odd", &KvWrite::new())
        .await?;
    let odd = consul
        .kv_get("config/with space/x+y", &QueryOptions::new())
        .await?
        .into_value();
    assert_eq!(
        odd.and_then(|e| e.value().map(<[u8]>::to_vec)),
        Some(b"odd".to_vec())
    );
    let listed = consul.kv_list("config/web/", &QueryOptions::new()).await?;
    assert_eq!(listed.value().len(), 2);
    let folders = consul.kv_keys("config/", Some('/')).await?;
    assert_eq!(
        folders,
        vec!["config/api/", "config/web/", "config/with space/"]
    );
    assert!(
        consul
            .kv_list("nothing/", &QueryOptions::new())
            .await?
            .value()
            .is_empty()
    );

    let current = consul
        .kv_get("config/web/limit", &QueryOptions::new())
        .await?
        .into_value();
    let index = current.map(|e| e.modify_index()).unwrap_or_default();
    assert!(
        !consul
            .kv_delete("config/web/limit", Some(index + 100))
            .await?
    );
    assert!(consul.kv_delete("config/web/limit", Some(index)).await?);
    consul.kv_delete_tree("config/").await?;
    assert!(consul.kv_keys("", None).await?.is_empty());

    for bad in ["", "/abs", "a/../b"] {
        let err = consul.kv_put(bad, b"x", &KvWrite::new()).await;
        assert!(
            matches!(
                err.as_ref().map_err(consul_error),
                Err(Some(ConsulError::InvalidRequest { .. }))
            ),
            "{bad}"
        );
    }
    let err = consul
        .kv_put("big", &vec![0; 512 * 1024 + 1], &KvWrite::new())
        .await;
    assert!(matches!(
        err.as_ref().map_err(consul_error),
        Err(Some(ConsulError::InvalidRequest { .. }))
    ));
    Ok(())
}

#[tokio::test]
async fn acl_tokens_and_retries() -> Result<(), NetError> {
    let agent = MockConsul::start_with(MockConsulOptions::new().acl_token("root-token"))?;
    let anonymous = client(&agent)?;
    let err = anonymous.catalog_services(&QueryOptions::new()).await;
    assert!(matches!(
        err.as_ref().map_err(consul_error),
        Err(Some(ConsulError::AccessDenied { .. }))
    ));
    let before = agent.requests().len();
    let wrong = ConsulClient::builder(agent.address())
        .allow_plain_http(true)
        .http_options(agent.client_options())
        .token("other")
        .build()?;
    assert!(wrong.catalog_services(&QueryOptions::new()).await.is_err());
    assert_eq!(agent.requests().len(), before + 1, "403 is not retried");

    let root = ConsulClient::builder(agent.address())
        .allow_plain_http(true)
        .http_options(agent.client_options())
        .token("root-token")
        .retry_policy(
            RetryPolicy::new()
                .max_attempts(3)
                .initial_backoff(Duration::from_millis(1)),
        )
        .build()?;
    assert!(!format!("{root:?}").contains("root-token"));
    // Two 503s, then success.
    agent.fail_requests(503, 2);
    root.catalog_services(&QueryOptions::new()).await?;
    // A CAS write is not retried after a 503.
    agent.fail_requests(503, 1);
    let before = agent.requests().len();
    let err = root.kv_put("k", b"v", &KvWrite::new().cas(0)).await;
    assert!(matches!(
        err.as_ref().map_err(consul_error),
        Err(Some(ConsulError::Status { status: 503, .. }))
    ));
    assert_eq!(agent.requests().len(), before + 1);
    Ok(())
}

#[tokio::test]
async fn tls_with_client_certificates() -> Result<(), Box<dyn std::error::Error>> {
    let pki = TestPki::generate()?.require_client_certificates();
    let identity = pki.client_certificate("gateway")?.identity()?;
    let with_certificate = pki.tls_options().client_identity(identity);
    let agent = MockConsul::start_with(MockConsulOptions::new().tls(pki))?;
    assert!(agent.address().starts_with("https://"));
    // Plain http to a TLS address is refused locally only when not allowed.
    let err = ConsulClient::builder(agent.address().replace("https", "http")).build();
    assert!(matches!(
        err.as_ref().map_err(consul_error),
        Err(Some(ConsulError::InvalidRequest { .. }))
    ));
    // Without a client certificate the handshake fails.
    let anonymous = ConsulClient::builder(agent.address())
        .http_options(agent.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    assert!(
        anonymous
            .catalog_services(&QueryOptions::new())
            .await
            .is_err()
    );
    // With one, over TLS, everything works.
    let consul = ConsulClient::builder(agent.address())
        .http_options(
            HttpClientOptions::new()
                .no_proxy()
                .tls_options(with_certificate),
        )
        .build()?;
    consul.register_service(&web("web-1", 8080)).await?;
    let services = consul.catalog_services(&QueryOptions::new()).await?;
    assert!(services.value().contains_key("web"));
    Ok(())
}
