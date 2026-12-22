//! Clients that carry credentials or signed payloads do not follow
//! redirects unless the caller opts in: one test per client. Each endpoint
//! answers every request with `307 Temporary Redirect` to a second server
//! (the "thief"), which must receive nothing.

use legalis_net::ethereum::EthereumClient;
use legalis_net::http::{HttpClient, RetryPolicy};
use legalis_net::jsonrpc::JsonRpcClient;
use legalis_net::k8s::{KubeClient, KubeConfig, WorkloadKind};
use legalis_net::neo4j::{Neo4jAuth, Neo4jClient, Statement};
use legalis_net::oidc::OidcClient;
use legalis_net::test_util::{MockHttpServer, MockResponse, TestPki};
use legalis_net::tsa::{TimeStampVerifier, TsaClient};
use legalis_net::{HttpClientOptions, NetError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// The thief answers JSON-RPC calls (echoing the id) and anything else
/// with an empty JSON object.
fn thief(server: MockHttpServer) -> MockHttpServer {
    for method in METHODS {
        server.on_prefix(method, "/").respond_with(|request| {
            let call: serde_json::Value = request.json().unwrap_or_default();
            if call.get("jsonrpc").is_some() {
                MockResponse::json(
                    200,
                    &serde_json::json!({"jsonrpc": "2.0", "id": call["id"], "result": "0x1"}),
                )
            } else {
                MockResponse::json(200, &serde_json::json!({}))
            }
        });
    }
    server
}

/// Every request to `endpoint` is redirected to the same path on `thief`.
fn redirecting(endpoint: MockHttpServer, thief: &MockHttpServer) -> MockHttpServer {
    for method in METHODS {
        let target = thief.base_url();
        endpoint
            .on_prefix(method, "/")
            .respond_with(move |request| {
                MockResponse::new(307).header("Location", &format!("{target}{}", request.path()))
            });
    }
    endpoint
}

fn plain_pair() -> Result<(MockHttpServer, MockHttpServer), NetError> {
    let thief = thief(MockHttpServer::start()?);
    let endpoint = redirecting(MockHttpServer::start()?, &thief);
    Ok((endpoint, thief))
}

/// Two TLS servers sharing one PKI, so a client trusting the endpoint
/// would also trust the thief.
fn tls_pair() -> Result<(MockHttpServer, MockHttpServer), NetError> {
    let pki = TestPki::generate()?;
    let thief = thief(MockHttpServer::start_tls_with(pki.clone(), &[b"http/1.1"])?);
    let endpoint = redirecting(MockHttpServer::start_tls_with(pki, &[b"http/1.1"])?, &thief);
    Ok((endpoint, thief))
}

/// A client that would follow redirects if allowed to.
fn following(server: &MockHttpServer) -> Result<HttpClient, NetError> {
    let client = HttpClient::builder(server.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    assert_ne!(client.max_redirects(), 0);
    Ok(client)
}

fn assert_redirect_refused(err: &NetError) {
    let status = err.status();
    assert_eq!(status, Some(307), "{err:?}");
}

#[tokio::test]
async fn http_client_without_redirects_keeps_its_settings() -> TestResult {
    let (endpoint, thief) = plain_pair()?;
    let client = following(&endpoint)?;
    let strict = client.without_redirects()?;
    assert_eq!(strict.max_redirects(), 0);
    assert_eq!(strict.retry_policy().max_attempts_value(), 1);
    assert_eq!(strict.max_response_bytes(), client.max_response_bytes());
    let response = strict
        .send_any_status(legalis_net::http::Request::get(&endpoint.url("/x"))?)
        .await?;
    assert_eq!(response.status(), 307);
    assert_eq!(thief.request_count(), 0);
    // The original still follows.
    client
        .send(legalis_net::http::Request::get(&endpoint.url("/x"))?)
        .await?;
    assert_eq!(thief.request_count(), 1);
    Ok(())
}

#[tokio::test]
async fn jsonrpc_does_not_follow_redirects_unless_opted_in() -> TestResult {
    let (endpoint, thief) = plain_pair()?;
    let rpc = JsonRpcClient::new(following(&endpoint)?, &endpoint.url("/rpc"))?
        .header("x-api-key", "secret-key")?;
    assert!(!rpc.follows_redirects());
    let err = rpc
        .call::<_, String>("eth_chainId", ())
        .await
        .err()
        .ok_or("must fail")?;
    assert_redirect_refused(&err);
    assert_eq!(thief.request_count(), 0);

    let rpc = rpc.follow_redirects(true);
    assert!(rpc.follows_redirects());
    let chain: String = rpc.call("eth_chainId", ()).await?;
    assert_eq!(chain, "0x1");
    assert_eq!(thief.request_count(), 1);
    Ok(())
}

#[tokio::test]
async fn ethereum_does_not_follow_redirects_unless_opted_in() -> TestResult {
    let (endpoint, thief) = plain_pair()?;
    let eth = EthereumClient::new(following(&endpoint)?, &endpoint.url("/rpc"))?;
    let err = eth.chain_id().await.err().ok_or("must fail")?;
    assert_redirect_refused(&err);
    assert_eq!(thief.request_count(), 0);

    let eth = eth.follow_redirects(true);
    assert_eq!(eth.chain_id().await?, 1);
    assert_eq!(thief.request_count(), 1);
    Ok(())
}

#[tokio::test]
async fn time_stamp_client_does_not_follow_redirects_unless_opted_in() -> TestResult {
    let (endpoint, thief) = plain_pair()?;
    let anchor = TestPki::generate()?.ca_der().to_vec();
    let verifier = TimeStampVerifier::builder()
        .trust_anchor_der(anchor)
        .build()?;
    let tsa = TsaClient::builder(endpoint.url("/tsa"))
        .verifier(verifier.clone())
        .header("authorization", "Bearer tsa-token")
        .http_client(following(&endpoint)?)
        .build()?;
    let err = tsa.timestamp(b"evidence").await.err().ok_or("must fail")?;
    assert_redirect_refused(&err);
    assert_eq!(thief.request_count(), 0);

    // With the opt-in the request reaches the redirect target (whose
    // answer is not a time-stamp response).
    let tsa = TsaClient::builder(endpoint.url("/tsa"))
        .verifier(verifier)
        .http_client(following(&endpoint)?)
        .follow_redirects(true)
        .build()?;
    assert!(tsa.timestamp(b"evidence").await.is_err());
    assert_eq!(thief.request_count(), 1);
    Ok(())
}

#[tokio::test]
async fn neo4j_does_not_follow_redirects_unless_opted_in() -> TestResult {
    let (endpoint, thief) = plain_pair()?;
    let build = |follow: bool| {
        Neo4jClient::builder(&endpoint.base_url())
            .auth(Neo4jAuth::basic("neo4j", "password"))
            .http_options(endpoint.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .follow_redirects(follow)
            .build()
    };
    let err = build(false)?
        .run(&Statement::new("RETURN 1"))
        .await
        .err()
        .ok_or("must fail")?;
    assert_redirect_refused(&err);
    assert_eq!(thief.request_count(), 0);
    let _ = build(true)?.run(&Statement::new("RETURN 1")).await;
    assert_eq!(thief.request_count(), 1);
    Ok(())
}

#[tokio::test]
async fn oidc_does_not_follow_redirects_unless_opted_in() -> TestResult {
    let (endpoint, thief) = plain_pair()?;
    let err = OidcClient::builder(&endpoint.base_url(), "client")
        .allow_insecure_http(true)
        .http_options(endpoint.client_options())
        .discover()
        .await
        .err()
        .ok_or("must fail")?;
    assert_redirect_refused(&err);
    assert_eq!(thief.request_count(), 0);
    let _ = OidcClient::builder(&endpoint.base_url(), "client")
        .allow_insecure_http(true)
        .http_options(endpoint.client_options())
        .follow_redirects(true)
        .discover()
        .await;
    assert_eq!(thief.request_count(), 1);
    Ok(())
}

#[tokio::test]
async fn kubernetes_does_not_follow_redirects_unless_opted_in() -> TestResult {
    let (endpoint, thief) = tls_pair()?;
    let ca = endpoint.pki().ok_or("TLS")?.ca_pem().to_string();
    let config = KubeConfig::explicit(&endpoint.base_url(), "kube-token", ca.as_bytes())?;
    let build = |follow: bool| {
        KubeClient::builder(config.clone())
            .http_options(HttpClientOptions::new().no_proxy())
            .retry_policy(RetryPolicy::no_retries())
            .follow_redirects(follow)
            .build()
    };
    let err = build(false)?
        .scale(WorkloadKind::Deployment, "prod", "web")
        .await
        .err()
        .ok_or("must fail")?;
    assert!(format!("{err:?}").contains("307"), "{err:?}");
    assert_eq!(thief.request_count(), 0);
    let _ = build(true)?
        .scale(WorkloadKind::Deployment, "prod", "web")
        .await;
    assert_eq!(thief.request_count(), 1);
    Ok(())
}

#[cfg(feature = "blob-s3")]
#[tokio::test]
async fn s3_does_not_follow_redirects_unless_opted_in() -> TestResult {
    use std::time::Duration;

    use legalis_net::blob::{BlobClient, BlobConfig, S3Settings};

    let (endpoint, thief) = plain_pair()?;
    let settings = S3Settings::new(
        &endpoint.base_url(),
        "eu-west-1",
        "evidence",
        "AKIDEXAMPLE",
        "secret",
    )
    .path_style(true)
    .timeout(Duration::from_secs(5));
    let build = |follow: bool| {
        BlobClient::builder(BlobConfig::s3(settings.clone()))
            .http_options(endpoint.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .follow_redirects(follow)
            .build()
    };
    let err = build(false)?.get("key").await.err().ok_or("must fail")?;
    assert!(format!("{err:?}").contains("307"), "{err:?}");
    assert_eq!(thief.request_count(), 0);
    let _ = build(true)?.get("key").await;
    assert_eq!(thief.request_count(), 1);
    Ok(())
}
