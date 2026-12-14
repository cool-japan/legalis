//! Plain-HTTP requests against in-process servers: user agent, total
//! timeout, redirect limit and proxy handling.

mod common;

use std::time::{Duration, Instant};

use legalis_net::{HttpClientOptions, USER_AGENT};

#[test]
fn user_agent_constant_names_crate_and_version() {
    assert_eq!(
        USER_AGENT,
        concat!("legalis-net/", env!("CARGO_PKG_VERSION"))
    );
}

#[tokio::test]
async fn default_client_sends_crate_user_agent() {
    let server = common::spawn_http_server("plain ok");
    let client = common::client(HttpClientOptions::new());
    let url = format!("http://127.0.0.1:{}/ua", server.addr.port());
    let body = client
        .get(&url)
        .send()
        .await
        .expect("GET must succeed")
        .text()
        .await
        .expect("body must be readable");
    assert_eq!(body, "plain ok");

    let head = server.join().expect("server must see a request");
    let expected = format!("user-agent: legalis-net/{}\r\n", env!("CARGO_PKG_VERSION"));
    assert!(
        head.to_ascii_lowercase().contains(&expected),
        "request head lacks {expected:?}: {head}"
    );
}

#[tokio::test]
async fn custom_user_agent_is_sent() {
    let server = common::spawn_http_server("ok");
    let client = common::client(HttpClientOptions::new().user_agent("legalis-test-agent/9"));
    let url = format!("http://127.0.0.1:{}/", server.addr.port());
    client.get(&url).send().await.expect("GET must succeed");
    let head = server.join().expect("server must see a request");
    assert!(
        head.to_ascii_lowercase()
            .contains("user-agent: legalis-test-agent/9\r\n"),
        "{head}"
    );
}

#[tokio::test]
async fn total_timeout_fires_against_silent_server() {
    let server = common::spawn_silent_server();
    let client = common::client(HttpClientOptions::new().timeout(Duration::from_millis(300)));
    let url = format!("http://127.0.0.1:{}/slow", server.addr.port());
    let started = Instant::now();
    let err = client
        .get(&url)
        .send()
        .await
        .expect_err("a silent server must time out");
    let elapsed = started.elapsed();
    server.finish();
    assert!(err.is_timeout(), "expected a timeout, got: {err:?}");
    assert!(
        elapsed < Duration::from_secs(5),
        "timeout took too long: {elapsed:?}"
    );
}

#[tokio::test]
async fn redirect_loop_is_cut_off() {
    let addr = common::spawn_redirect_loop_server();
    let client = common::client(HttpClientOptions::new().max_redirects(3));
    let url = format!("http://127.0.0.1:{}/", addr.port());
    let err = client
        .get(&url)
        .send()
        .await
        .expect_err("an endless redirect loop must fail");
    assert!(err.is_redirect(), "expected a redirect error, got: {err:?}");
}

#[test]
fn defaults_are_documented_values() {
    let options = HttpClientOptions::new();
    assert_eq!(
        options.connect_timeout_value(),
        legalis_net::DEFAULT_CONNECT_TIMEOUT
    );
    assert_eq!(options.timeout_value(), Some(legalis_net::DEFAULT_TIMEOUT));
    assert_eq!(
        options.max_redirects_value(),
        legalis_net::DEFAULT_MAX_REDIRECTS
    );
    assert_eq!(HttpClientOptions::new().no_timeout().timeout_value(), None);
    assert!(options.uses_environment_proxies());
    assert!(
        !HttpClientOptions::new()
            .no_proxy()
            .uses_environment_proxies()
    );
}

/// A client routed to a proxy never reaches the test server; the server's
/// accept deadline must still let `join` return (with an error) instead of
/// hanging the test.
#[tokio::test]
async fn server_helper_terminates_when_client_is_sent_to_a_proxy() {
    let refusing = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let proxy_addr = refusing.local_addr().expect("local addr");
    drop(refusing);

    let server = common::spawn_http_server_with_deadline("unreached", Duration::from_secs(1));
    let proxy = reqwest::Proxy::all(format!("http://{proxy_addr}")).expect("proxy URL must parse");
    let client = HttpClientOptions::new()
        .client_builder()
        .expect("builder must build")
        .proxy(proxy)
        .build()
        .expect("client must build");
    let url = format!("http://127.0.0.1:{}/", server.addr.port());
    let err = client
        .get(&url)
        .send()
        .await
        .expect_err("the refusing proxy must fail the request");
    assert!(err.is_connect(), "expected a connect error, got: {err:?}");

    let started = Instant::now();
    let joined = server.join();
    assert!(joined.is_err(), "server must report that nobody connected");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "join took {:?}",
        started.elapsed()
    );
}

/// Re-run this test binary with proxy variables pointing at a refusing port;
/// every other test must still pass, and in time.
#[test]
fn this_suite_passes_with_hostile_proxy_environment() {
    common::rerun_self_with_hostile_proxy_env("this_suite_passes_with_hostile_proxy_environment");
}
