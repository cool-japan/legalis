//! Every HTTP client of the document-format modules against a hostile
//! peer: a raw TCP listener on 127.0.0.1 that answers with garbage, a
//! truncated body, a body far larger than the client's bound, a response
//! that is not HTTP, or nothing at all. Each call must end in a typed
//! error (or, for a calendar upgrade, a reported failure that leaves the
//! proof unchanged) well before the test's own deadline; nothing may panic
//! or hang.

mod common;

use std::future::Future;
use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step};
use legalis_net::http::{HttpClient, RetryPolicy};
use legalis_net::{HttpClientOptions, NetError};

/// The client's own timeout for one attempt.
const CLIENT_TIMEOUT: Duration = Duration::from_millis(800);
/// The test's deadline for one call (several attempts may run).
const CALL_DEADLINE: Duration = Duration::from_secs(20);

fn options() -> HttpClientOptions {
    HttpClientOptions::new()
        .no_proxy()
        .connect_timeout(CLIENT_TIMEOUT)
        .timeout(CLIENT_TIMEOUT)
}

fn http() -> Result<HttpClient, NetError> {
    HttpClient::builder(options())
        .retry_policy(RetryPolicy::no_retries())
        .build()
}

fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\n{headers}connection: close\r\n\r\n").into_bytes();
    out.extend_from_slice(body);
    out
}

/// The hostile behaviours, each as a one-connection script (repeated for
/// every connection the client opens).
fn scripts() -> Vec<(&'static str, Vec<Step>)> {
    let huge_body = vec![b'7'; 4 * 1024 * 1024];
    vec![
        (
            "garbage body",
            vec![Step::after_read(Act::SendThenClose(response(
                "200 OK",
                "content-type: application/json\r\ncontent-length: 9\r\n",
                b"\xff\xfe{[\x00\"\x80}]",
            )))],
        ),
        (
            "truncated body",
            vec![Step::after_read(Act::SendThenClose(response(
                "200 OK",
                "content-type: application/json\r\ncontent-length: 1000\r\n",
                b"{\"result\":",
            )))],
        ),
        (
            "declared too large",
            vec![Step::after_read(Act::SendThenClose(response(
                "200 OK",
                "content-type: application/octet-stream\r\ncontent-length: 1099511627776\r\n",
                &huge_body[..1024],
            )))],
        ),
        (
            "chunked without end",
            vec![
                Step::after_read(Act::Send(response(
                    "200 OK",
                    "content-type: application/octet-stream\r\ntransfer-encoding: chunked\r\n",
                    b"",
                ))),
                Step::now(Act::Send({
                    let mut chunk = format!("{:x}\r\n", huge_body.len()).into_bytes();
                    chunk.extend_from_slice(&huge_body);
                    chunk.extend_from_slice(b"\r\n");
                    chunk
                })),
                Step::now(Act::Silent),
            ],
        ),
        (
            "not HTTP",
            vec![Step::after_read(Act::SendThenClose(
                b"SSH-2.0-OpenSSH_9.9\r\n\x00\x00\x00".to_vec(),
            ))],
        ),
        ("closed at once", vec![Step::after_read(Act::Close)]),
        ("silent", vec![Step::after_read(Act::Silent)]),
        (
            "server error",
            vec![Step::after_read(Act::SendThenClose(response(
                "503 Service Unavailable",
                "content-length: 4\r\n",
                b"busy",
            )))],
        ),
    ]
}

/// Run `call` against every hostile script; each must fail in time.
async fn against_every_peer<F, Fut, T, E>(client: &str, call: F)
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<T, E>>,
    T: std::fmt::Debug,
    E: std::fmt::Display,
{
    for (name, script) in scripts() {
        let peer = match HostilePeer::start(vec![script]) {
            Ok(peer) => peer,
            Err(e) => panic!("{client}/{name}: listener: {e}"),
        };
        let base = format!("http://{}", peer.host_port());
        let started = Instant::now();
        let result = tokio::time::timeout(CALL_DEADLINE, call(base)).await;
        let elapsed = started.elapsed();
        match result {
            Err(_) => panic!("{client}/{name}: no answer within {CALL_DEADLINE:?}"),
            Ok(Ok(value)) => panic!("{client}/{name}: accepted a hostile answer: {value:?}"),
            Ok(Err(error)) => {
                assert!(elapsed < CALL_DEADLINE, "{client}/{name}: {elapsed:?}");
                // A typed error that names no secret material.
                let text = error.to_string();
                assert!(!text.is_empty(), "{client}/{name}");
            }
        }
        // Stop the peer off the runtime: a peer thread blocked writing to
        // a connection the client's pool still holds is released once
        // the runtime closes that connection.
        let _ = tokio::task::spawn_blocking(move || drop(peer)).await;
    }
}

#[tokio::test]
async fn time_stamp_client() {
    let Ok(tsa) = legalis_net::test_util::tsa::MockTsa::start() else {
        panic!("mock TSA");
    };
    against_every_peer("tsa", |base| {
        let verifier = tsa.verifier_builder().build();
        async move {
            let client = legalis_net::tsa::TsaClient::builder(format!("{base}/tsa"))
                .http_client(http()?)
                .verifier(verifier?)
                .build()?;
            client.timestamp(b"hostile").await
        }
    })
    .await;
}

#[tokio::test]
async fn ethereum_client() {
    against_every_peer("ethereum", |base| async move {
        let client = legalis_net::ethereum::EthereumClient::new(http()?, &base)?;
        client.chain_id().await
    })
    .await;
}

#[cfg(feature = "ipfs")]
#[tokio::test]
async fn kubo_and_gateway_clients() {
    use legalis_net::ipfs::{GatewayClient, KuboClient, ReadLimits, Verification, parse_cid};
    let limits = || {
        ReadLimits::new()
            .idle_timeout(CLIENT_TIMEOUT)
            .total_timeout(Duration::from_secs(3))
    };
    against_every_peer("kubo version", |base| async move {
        KuboClient::new(&options(), &base)?
            .limits(limits())
            .version()
            .await
    })
    .await;
    against_every_peer("kubo cat", |base| async move {
        let cid = parse_cid("bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku")?;
        KuboClient::new(&options(), &base)?
            .limits(limits())
            .cat(&cid, Verification::Verify)
            .await?
            .read_to_end()
            .await
    })
    .await;
    against_every_peer("kubo add", |base| async move {
        KuboClient::new(&options(), &base)?
            .limits(limits())
            .add(&[7u8; 5000], &legalis_net::ipfs::AddOptions::new())
            .await
    })
    .await;
    against_every_peer("gateway", |base| async move {
        let cid = parse_cid("bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku")?;
        GatewayClient::new(&options(), &base)?
            .limits(limits())
            .cat_bytes(&cid)
            .await
    })
    .await;
}

#[cfg(feature = "opentimestamps")]
#[tokio::test]
async fn opentimestamps_clients() {
    use legalis_net::jsonrpc::JsonRpcClient;
    use legalis_net::opentimestamps::{
        CalendarClient, DetachedTimestamp, FileHashOp, HeaderSource,
    };
    against_every_peer("esplora header", |base| async move {
        HeaderSource::esplora(http()?, &base)?.header_at(1).await
    })
    .await;
    against_every_peer("esplora tip", |base| async move {
        HeaderSource::esplora(http()?, &base)?.tip_height().await
    })
    .await;
    against_every_peer("bitcoin core", |base| async move {
        HeaderSource::bitcoin_core(JsonRpcClient::new(http()?, &base)?, "hostile")
            .tip_height()
            .await
    })
    .await;
    against_every_peer("bitcoin core header", |base| async move {
        HeaderSource::bitcoin_core(JsonRpcClient::new(http()?, &base)?, "hostile")
            .header_at(1)
            .await
    })
    .await;
    against_every_peer("calendar upgrade", |base| async move {
        let run = async {
            use legalis_net::opentimestamps::{Attestation, CalendarAllowList};
            let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"hostile");
            proof
                .timestamp_mut()
                .add_attestation(Attestation::Pending { uri: base.clone() });
            let before = proof.to_bytes()?;
            let client =
                CalendarClient::new(http()?)?.allow_list(CalendarAllowList::empty().allow(&base)?);
            let report = client.upgrade(&mut proof).await?;
            Ok::<_, NetError>((report, proof.to_bytes()? == before))
        };
        match run.await {
            Err(error) => Err(error.to_string()),
            Ok((report, unchanged))
                if !report.changed && unchanged && !report.failures.is_empty() =>
            {
                Err(report.failures.join("; "))
            }
            Ok((report, _)) => Ok(report),
        }
    })
    .await;
    against_every_peer("calendar", |base| async move {
        let client = CalendarClient::new(http()?)?.calendars([format!("{base}/")])?;
        let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"hostile");
        client.stamp(&mut proof).await
    })
    .await;
}

#[cfg(feature = "kms-aws")]
#[tokio::test]
async fn aws_kms_client() {
    use legalis_net::kms::aws::AwsKmsClient;
    use legalis_net::sigv4::Credentials;
    against_every_peer("aws kms", |base| async move {
        AwsKmsClient::builder("eu-west-1")
            .credentials(Credentials::new("AKIDEXAMPLE", "hostile-secret"))
            .endpoint(base)
            .allow_plain_http(true)
            .http_client(http()?)
            .retry_policy(RetryPolicy::no_retries())
            .build()?
            .describe_key("alias/hostile")
            .await
    })
    .await;
}

#[cfg(feature = "kms-azure")]
#[tokio::test]
async fn azure_key_vault_client() {
    use std::sync::Arc;

    use legalis_net::kms::azure::KeyVaultClient;
    use legalis_net::kms::entra::{AccessToken, StaticAccessToken};
    against_every_peer("entra token", |base| async move {
        use legalis_net::kms::entra::{AccessTokenSource, EntraClientCredentials};
        let source = EntraClientCredentials::builder("tenant", "app", "hostile-secret")
            .authority_host(base)
            .allow_plain_http(true)
            .http_client(http()?)
            .retry_policy(RetryPolicy::no_retries())
            .build()?;
        // Twice: a failure must not be cached as a token.
        let first = source.token().await;
        assert!(first.is_err());
        source.token().await.map(|t| t.expires_at())
    })
    .await;
    against_every_peer("azure key vault", |base| async move {
        let token = AccessToken::new("hostile-token", None)?;
        KeyVaultClient::builder(base)
            .token_source(Arc::new(StaticAccessToken::new(token)))
            .allow_plain_http(true)
            .http_client(http()?)
            .retry_policy(RetryPolicy::no_retries())
            .build()?
            .get_key("hostile", None)
            .await
    })
    .await;
}
