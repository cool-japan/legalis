//! Plain-HTTP requests against in-process servers: user agent, total
//! timeout, redirect limit and proxy handling.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use legalis_net::test_util::{MockHttpServer, MockResponse};
use legalis_net::{HttpClientOptions, USER_AGENT};

fn http_server(body: &str) -> MockHttpServer {
    let server = MockHttpServer::start().expect("mock server must start");
    server
        .on_prefix("GET", "/")
        .respond(MockResponse::text(200, body));
    server
}

#[test]
fn user_agent_constant_names_crate_and_version() {
    assert_eq!(
        USER_AGENT,
        concat!("legalis-net/", env!("CARGO_PKG_VERSION"))
    );
}

#[tokio::test]
async fn default_client_sends_crate_user_agent() {
    let server = http_server("plain ok");
    let client = common::client(HttpClientOptions::new());
    let url = server.url("/ua");
    let body = client
        .get(&url)
        .send()
        .await
        .expect("GET must succeed")
        .text()
        .await
        .expect("body must be readable");
    assert_eq!(body, "plain ok");

    let requests = server.requests();
    let expected = format!("legalis-net/{}", env!("CARGO_PKG_VERSION"));
    assert_eq!(requests[0].header("user-agent"), Some(expected.as_str()));
}

#[tokio::test]
async fn custom_user_agent_is_sent() {
    let server = http_server("ok");
    let client = common::client(HttpClientOptions::new().user_agent("legalis-test-agent/9"));
    client
        .get(server.url("/"))
        .send()
        .await
        .expect("GET must succeed");
    assert_eq!(
        server.requests()[0].header("user-agent"),
        Some("legalis-test-agent/9")
    );
}

#[tokio::test]
async fn total_timeout_fires_against_silent_server() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/slow")
        .respond(MockResponse::ok().delay(Duration::from_secs(30)));
    let client = common::client(HttpClientOptions::new().timeout(Duration::from_millis(300)));
    let url = server.url("/slow");
    let started = Instant::now();
    let err = client
        .get(&url)
        .send()
        .await
        .expect_err("a silent server must time out");
    let elapsed = started.elapsed();
    drop(server);
    assert!(err.is_timeout(), "expected a timeout, got: {err:?}");
    assert!(
        elapsed < Duration::from_secs(5),
        "timeout took too long: {elapsed:?}"
    );
}

#[tokio::test]
async fn redirect_loop_is_cut_off() {
    let server = MockHttpServer::start().expect("server");
    let hops = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&hops);
    server.on_prefix("GET", "/").respond_with(move |_| {
        let hop = counter.fetch_add(1, Ordering::SeqCst) + 1;
        MockResponse::new(302).header("Location", &format!("/hop{hop}"))
    });
    let client = common::client(HttpClientOptions::new().max_redirects(3));
    let url = server.url("/");
    let err = client
        .get(&url)
        .send()
        .await
        .expect_err("an endless redirect loop must fail");
    assert!(err.is_redirect(), "expected a redirect error, got: {err:?}");
    assert_eq!(
        hops.load(Ordering::SeqCst),
        4,
        "the first request and 3 redirects"
    );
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

/// A client routed to a refusing proxy never reaches the server.
#[tokio::test]
async fn client_sent_to_a_refusing_proxy_never_reaches_the_server() {
    let refusing = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let proxy_addr = refusing.local_addr().expect("local addr");
    drop(refusing);

    let server = http_server("unreached");
    let proxy = reqwest::Proxy::all(format!("http://{proxy_addr}")).expect("proxy URL must parse");
    let client = HttpClientOptions::new()
        .client_builder()
        .expect("builder must build")
        .proxy(proxy)
        .build()
        .expect("client must build");
    let err = client
        .get(server.url("/"))
        .send()
        .await
        .expect_err("the refusing proxy must fail the request");
    assert!(err.is_connect(), "expected a connect error, got: {err:?}");
    let started = Instant::now();
    assert!(
        server
            .wait_for_requests(1, Duration::from_millis(200))
            .is_err()
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Re-run this test binary with proxy variables pointing at a refusing port;
/// every other test must still pass, and in time.
#[test]
fn this_suite_passes_with_hostile_proxy_environment() {
    common::rerun_self_with_hostile_proxy_env("this_suite_passes_with_hostile_proxy_environment");
}
