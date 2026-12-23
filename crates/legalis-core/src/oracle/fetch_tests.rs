//! Fetching against legalis-net's in-process mock HTTP server, Ethereum
//! node and IPFS node.
#![allow(clippy::unwrap_used)]

use super::abi::{self, chainlink_decimals_call, chainlink_latest_round_call};
use super::abi_tests::round_bytes;
use super::fetch::*;
use super::{OracleRegistry, OracleRequest, OracleSource, OracleValue};
use crate::clock::FixedClock;
use crate::money::Decimal;
use legalis_crypto::secp256k1::EthereumAddress;
use legalis_net::ethereum::EthereumClient;
use legalis_net::http::HttpClient;
use legalis_net::test_util::ethereum::MockEthereumNode;
use legalis_net::test_util::{MockHttpServer, MockResponse};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_700_000_000;

fn runtime() -> Result<tokio::runtime::Runtime, std::io::Error> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::from_unix_seconds(NOW).unwrap())
}

fn feed_address() -> EthereumAddress {
    "0x5f4ec3df9cbd43714fe2740f5e3616155c5b8419"
        .parse()
        .unwrap()
}

fn request(source: OracleSource, params: &[(&str, &str)]) -> OracleRequest {
    let mut r = OracleRequest::new("req".to_string(), source);
    for (k, v) in params {
        r = r.with_param(k.to_string(), v.to_string());
    }
    r
}

fn eth_fetcher(node: &MockEthereumNode) -> Result<OracleFetcher, Box<dyn std::error::Error>> {
    let eth = EthereumClient::new(HttpClient::new(&node.client_options())?, &node.url())?;
    Ok(OracleFetcher::new().with_ethereum(eth).with_clock(clock()))
}

fn word(v: u128) -> Vec<u8> {
    let mut w = vec![0u8; 32];
    w[16..].copy_from_slice(&v.to_be_bytes());
    w
}

fn chainlink_node(
    round: u128,
    answer: i128,
    updated: i64,
    answered: u128,
) -> Result<MockEthereumNode, Box<dyn std::error::Error>> {
    let node = MockEthereumNode::start(1)?;
    node.on_call(feed_address(), &chainlink_decimals_call(), &word(8));
    node.on_call(
        feed_address(),
        &chainlink_latest_round_call(),
        &round_bytes(round, answer, 0, u128::try_from(updated)?, answered),
    );
    Ok(node)
}

fn chainlink_request() -> OracleRequest {
    request(
        OracleSource::Chainlink,
        &[("address", "0x5f4ec3df9cbd43714fe2740f5e3616155c5b8419")],
    )
}

#[test]
fn chainlink_latest_round_is_read_and_scaled() -> TestResult {
    let node = chainlink_node(42, 123_456_789_012, NOW - 60, 42)?;
    let fetcher = eth_fetcher(&node)?.with_max_age(3600);
    let reading = runtime()?.block_on(fetcher.fetch(&chainlink_request()))?;
    assert_eq!(reading.decimal, Some("1234.56789012".parse::<Decimal>()?));
    assert_eq!(reading.value, OracleValue::Float(1234.56789012));
    assert_eq!(reading.observed_at, Some(NOW - 60));
    assert_eq!(reading.round_id, Some(42));
    assert_eq!(
        node.methods().iter().filter(|m| *m == "eth_call").count(),
        2
    );

    let mut registry = OracleRegistry::new();
    registry.register_feed("eth-usd", OracleSource::Chainlink, OracleValue::Integer(0));
    registry.apply_reading("eth-usd", &reading)?;
    let feed = registry.get_feed("eth-usd").ok_or("feed")?;
    assert_eq!(feed.last_updated, u64::try_from(NOW - 60)?);
    Ok(())
}

#[test]
fn stale_future_and_incomplete_rounds_are_rejected() -> TestResult {
    let rt = runtime()?;
    let stale = chainlink_node(42, 1, NOW - 7200, 42)?;
    let err = rt
        .block_on(
            eth_fetcher(&stale)?
                .with_max_age(3600)
                .fetch(&chainlink_request()),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        OracleFetchError::Stale {
            age_seconds: 7200,
            max_age_seconds: 3600
        }
    ));
    // The same reading passes without a maximum age, and fails with a
    // per-request max_age.
    assert!(
        rt.block_on(eth_fetcher(&stale)?.fetch(&chainlink_request()))
            .is_ok()
    );
    let mut req = chainlink_request();
    req.params.insert("max_age".into(), "60".into());
    assert!(matches!(
        rt.block_on(eth_fetcher(&stale)?.fetch(&req)),
        Err(OracleFetchError::Stale { .. })
    ));

    let future = chainlink_node(42, 1, NOW + 3600, 42)?;
    assert!(matches!(
        rt.block_on(eth_fetcher(&future)?.fetch(&chainlink_request())),
        Err(OracleFetchError::FromTheFuture {
            ahead_seconds: 3600
        })
    ));
    let carried_over = chainlink_node(42, 1, NOW, 41)?;
    assert!(matches!(
        rt.block_on(eth_fetcher(&carried_over)?.fetch(&chainlink_request())),
        Err(OracleFetchError::IncompleteRound(_))
    ));
    let never = chainlink_node(42, 1, 0, 42)?;
    assert!(matches!(
        rt.block_on(eth_fetcher(&never)?.fetch(&chainlink_request())),
        Err(OracleFetchError::IncompleteRound(_))
    ));
    Ok(())
}

#[test]
fn malformed_chain_answers_are_rejected() -> TestResult {
    let node = MockEthereumNode::start(1)?;
    node.on_call(feed_address(), &chainlink_decimals_call(), &word(8));
    let mut short = round_bytes(1, 1, 0, 1, 1);
    short.pop();
    node.on_call(feed_address(), &chainlink_latest_round_call(), &short);
    let rt = runtime()?;
    assert!(matches!(
        rt.block_on(eth_fetcher(&node)?.fetch(&chainlink_request())),
        Err(OracleFetchError::InvalidResponse(_))
    ));
    // A contract that is not a feed: the node reverts the call.
    let empty = MockEthereumNode::start(1)?;
    assert!(matches!(
        rt.block_on(eth_fetcher(&empty)?.fetch(&chainlink_request())),
        Err(OracleFetchError::Net(_))
    ));
    Ok(())
}

#[test]
fn api3_and_band_feeds() -> TestResult {
    let node = MockEthereumNode::start(1)?;
    let mut api3 = word(2_500_000_000_000_000_000);
    api3.extend(word(u128::try_from(NOW - 10)?));
    node.on_call(feed_address(), &abi::api3_read_call(), &api3);
    let mut band = word(2_000_250_000_000_000_000_000);
    band.extend(word(u128::try_from(NOW - 5)?));
    band.extend(word(u128::try_from(NOW - 30)?));
    node.on_call(
        feed_address(),
        &abi::band_reference_call("ETH", "USD"),
        &band,
    );
    let rt = runtime()?;
    let fetcher = eth_fetcher(&node)?;
    let a = rt.block_on(fetcher.fetch(&request(
        OracleSource::Api3,
        &[("address", "0x5f4ec3df9cbd43714fe2740f5e3616155c5b8419")],
    )))?;
    assert_eq!(a.decimal, Some("2.5".parse::<Decimal>()?));
    assert_eq!(a.observed_at, Some(NOW - 10));
    let b = rt.block_on(fetcher.fetch(&request(
        OracleSource::BandProtocol,
        &[
            ("address", "0x5f4ec3df9cbd43714fe2740f5e3616155c5b8419"),
            ("base", "ETH"),
            ("quote", "USD"),
        ],
    )))?;
    assert_eq!(b.decimal, Some("2000.25".parse::<Decimal>()?));
    // The older of the two update times.
    assert_eq!(b.observed_at, Some(NOW - 30));
    Ok(())
}

#[test]
fn unconfigured_sources_are_not_configured() -> TestResult {
    let rt = runtime()?;
    let fetcher = OracleFetcher::new().with_clock(clock());
    for source in [
        OracleSource::Chainlink,
        OracleSource::HttpApi,
        OracleSource::GovernmentDb,
        OracleSource::InternalDb,
    ] {
        let mut req = request(source, &[("path", "/x"), ("pointer", "/v")]);
        req.params.insert(
            "address".into(),
            "0x5f4ec3df9cbd43714fe2740f5e3616155c5b8419".into(),
        );
        match rt.block_on(fetcher.fetch(&req)) {
            Err(OracleFetchError::Backend(e)) => assert!(e.is_not_configured(), "{e}"),
            other => panic!("{source}: unexpected {other:?}"),
        }
    }
    Ok(())
}

#[test]
fn http_json_source_reads_value_and_source_time() -> TestResult {
    let server = MockHttpServer::start()?;
    server
        .on("GET", "/v1/people/e1")
        .respond(MockResponse::json(
            200,
            &serde_json::json!({"data": {"age": 42, "income": 50000.5, "region": "JP",
                                     "as_of": "2023-11-14T22:00:00Z"}}),
        ));
    server
        .on("GET", "/v1/missing")
        .respond(MockResponse::text(404, "no"));
    let http = HttpClient::new(&server.client_options())?;
    let source = HttpJsonSource::new(http, &server.base_url())?.with_bearer_token("t0ken");
    let fetcher = OracleFetcher::new()
        .with_http_source(OracleSource::GovernmentDb, source)
        .with_clock(clock())
        .with_max_age(86_400);
    let rt = runtime()?;
    let age = rt.block_on(fetcher.fetch(&request(
        OracleSource::GovernmentDb,
        &[
            ("path", "/v1/people/e1"),
            ("pointer", "/data/age"),
            ("timestamp_pointer", "/data/as_of"),
        ],
    )))?;
    assert_eq!(age.value, OracleValue::Integer(42));
    // 2023-11-14T22:00:00Z = 1_699_999_200
    assert_eq!(age.observed_at, Some(1_699_999_200));
    let requests = server.requests();
    assert_eq!(requests[0].header("authorization"), Some("Bearer t0ken"));

    let income = rt.block_on(fetcher.fetch(&request(
        OracleSource::GovernmentDb,
        &[
            ("path", "/v1/people/e1"),
            ("pointer", "/data/income"),
            ("max_age", "0"),
            ("timestamp_pointer", "/data/as_of"),
        ],
    )));
    assert!(matches!(income, Err(OracleFetchError::Stale { .. })));

    // No time, but a maximum age is required.
    let no_time = rt.block_on(fetcher.fetch(&request(
        OracleSource::GovernmentDb,
        &[("path", "/v1/people/e1"), ("pointer", "/data/region")],
    )));
    assert!(matches!(no_time, Err(OracleFetchError::MissingTimestamp)));

    // Wrong pointer, error status, and paths that leave the base URL.
    for (path, pointer) in [("/v1/people/e1", "/data/nope"), ("/v1/missing", "/x")] {
        assert!(
            rt.block_on(fetcher.fetch(&request(
                OracleSource::GovernmentDb,
                &[
                    ("path", path),
                    ("pointer", pointer),
                    ("max_age", "999999999")
                ],
            )))
            .is_err()
        );
    }
    for path in ["v1", "//evil.example/x", "/a/../b", "/x\\y", "http://evil/"] {
        assert!(matches!(
            rt.block_on(fetcher.fetch(&request(
                OracleSource::GovernmentDb,
                &[("path", path), ("pointer", "/x")],
            ))),
            Err(OracleFetchError::InvalidRequest(_))
        ));
    }
    Ok(())
}

/// Paths that a URL parser or a server would normalise out of the configured
/// base path are refused before any request is sent: percent-encoded dot
/// segments (`reqwest::Url` resolves `%2e%2e` like `..`), encoded separators,
/// double encoding, dot segments with path parameters and malformed escapes.
#[test]
fn http_paths_cannot_leave_the_base_path() -> TestResult {
    let server = MockHttpServer::start()?;
    server
        .on("GET", "/api/v1/rate")
        .respond(MockResponse::json(200, &serde_json::json!({"v": 1})));
    for outside in ["/admin/secret", "/v1/rate", "/api/admin/secret"] {
        server
            .on("GET", outside)
            .respond(MockResponse::json(200, &serde_json::json!({"v": 2})));
    }
    let http = HttpClient::new(&server.client_options())?;
    let base = format!("{}/api", server.base_url());
    let source = HttpJsonSource::new(http, &base)?.with_bearer_token("t0ken");
    let fetcher = OracleFetcher::new()
        .with_http_source(OracleSource::HttpApi, source)
        .with_clock(clock());
    let rt = runtime()?;
    let inside = rt.block_on(fetcher.fetch(&request(
        OracleSource::HttpApi,
        &[("path", "/v1/rate"), ("pointer", "/v")],
    )))?;
    assert_eq!(inside.value, OracleValue::Integer(1));
    let sent = server.request_count();
    for path in [
        "/%2e%2e/admin/secret",
        "/%2E%2E/admin/secret",
        "/.%2e/admin/secret",
        "/%2e./admin/secret",
        "/v1/%2e%2e/%2e%2e/admin/secret",
        "/%2e/v1/rate",
        "/v1%2f..%2f..%2fadmin/secret",
        "/v1/..%2fadmin/secret",
        "/v1/..%5cadmin/secret",
        "/%252e%252e/admin/secret",
        "/..;x=1/admin/secret",
        "/v1/.;/rate",
        "/v1/%00",
        "/v1/%0d%0aHost:%20evil",
        "/v1/%zz",
        "/v1/%2",
        "/v1/rate%",
    ] {
        let got = rt.block_on(fetcher.fetch(&request(
            OracleSource::HttpApi,
            &[("path", path), ("pointer", "/v")],
        )));
        assert!(
            matches!(got, Err(OracleFetchError::InvalidRequest(_))),
            "{path}: {got:?}"
        );
    }
    assert_eq!(
        server.request_count(),
        sent,
        "a refused path must not reach the network: {:?}",
        server
            .requests()
            .iter()
            .map(|r| r.path().to_string())
            .collect::<Vec<_>>()
    );
    // Ordinary paths with dots, escapes and parameters stay usable.
    server
        .on("GET", "/api/.well-known/rates.v2/a..b/c;rev=3/%E6%B3%95")
        .respond(MockResponse::json(200, &serde_json::json!({"v": 3})));
    let dotted = rt.block_on(fetcher.fetch(&request(
        OracleSource::HttpApi,
        &[
            (
                "path",
                "/.well-known/rates.v2/a..b/c;rev=3/%E6%B3%95?q=a%2Fb%25",
            ),
            ("pointer", "/v"),
        ],
    )))?;
    assert_eq!(dotted.value, OracleValue::Integer(3));
    Ok(())
}

/// A base URL fixes scheme, host, port and path prefix; one that carries a
/// query or a fragment (the appended path would land inside it) or that does
/// not parse is refused when the source is built.
#[test]
fn http_base_url_must_be_a_plain_prefix() -> TestResult {
    let server = MockHttpServer::start()?;
    let http = HttpClient::new(&server.client_options())?;
    for base in [
        "https://example.test/api?key=1",
        "https://example.test/api#frag",
        "https://",
        "https://[::1/api",
        "https://exa mple.test/api",
        "ftp://example.test/api",
        "example.test/api",
    ] {
        assert!(
            matches!(
                HttpJsonSource::new(http.clone(), base),
                Err(OracleFetchError::InvalidRequest(_))
            ),
            "{base}"
        );
    }
    for base in [
        "https://example.test",
        "https://example.test/",
        "http://example.test:8080/api/v2/",
    ] {
        assert!(HttpJsonSource::new(http.clone(), base).is_ok(), "{base}");
    }
    Ok(())
}

/// The second line of defence on its own: whatever text produced a request,
/// its parsed URL must lie below the base (scheme, host, port, path prefix).
#[test]
fn http_requests_are_confined_to_the_parsed_base() -> TestResult {
    use legalis_net::http::Request;
    let server = MockHttpServer::start()?;
    let http = HttpClient::new(&server.client_options())?;
    let source = HttpJsonSource::new(http, "https://example.test:8443/api/")?;
    for url in [
        "https://example.test:8443/api/v1/rate",
        "https://example.test:8443/api/",
        "https://EXAMPLE.test:8443/api/v1/../v2/rate?x=/../y",
    ] {
        assert!(source.confined(Request::get(url)?).is_ok(), "{url}");
    }
    for url in [
        "https://example.test:8443/api/../admin",
        "https://example.test:8443/api/%2e%2e/admin",
        "https://example.test:8443/api/v1/.%2E/%2e./admin",
        "https://example.test:8443/api",
        "https://example.test:8443/apix/v1",
        "https://example.test:8443/",
        "https://example.test/api/v1",
        "https://example.test:8444/api/v1",
        "http://example.test:8443/api/v1",
        "https://example.test.evil.example:8443/api/v1",
        "https://user@example.test:8443/api/v1",
        "https://evil.example/https://example.test:8443/api/v1",
    ] {
        assert!(
            matches!(
                source.confined(Request::get(url)?),
                Err(OracleFetchError::InvalidRequest(_))
            ),
            "{url}"
        );
    }
    Ok(())
}

/// The bearer token and credentials in the base URL never appear in `Debug`
/// output.
#[test]
fn http_source_debug_shows_no_secret() -> TestResult {
    let server = MockHttpServer::start()?;
    let http = HttpClient::new(&server.client_options())?;
    let source = HttpJsonSource::new(http, "https://user:hunter2@example.test/api")?
        .with_bearer_token("s3cret-t0ken");
    let shown = format!("{source:?}");
    assert!(!shown.contains("s3cret-t0ken"), "{shown}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("example.test"), "{shown}");
    Ok(())
}

#[test]
fn application_client_serves_its_source() -> TestResult {
    struct Fixed;
    impl OracleClient for Fixed {
        fn fetch<'a>(&'a self, request: &'a OracleRequest) -> FetchFuture<'a> {
            let source = request.source;
            Box::pin(async move {
                Ok(OracleReading {
                    source,
                    value: OracleValue::Bool(true),
                    decimal: None,
                    observed_at: Some(NOW - 1),
                    round_id: None,
                })
            })
        }
    }
    let fetcher = OracleFetcher::new()
        .with_client(OracleSource::InternalDb, Arc::new(Fixed))
        .with_clock(clock())
        .with_max_age(10);
    let reading = runtime()?.block_on(fetcher.fetch(&request(OracleSource::InternalDb, &[])))?;
    assert_eq!(reading.value, OracleValue::Bool(true));
    Ok(())
}

#[cfg(feature = "ipfs")]
#[test]
fn ipfs_content_is_read_verified() -> TestResult {
    use legalis_net::ipfs::{AddOptions, GatewayClient};
    use legalis_net::test_util::ipfs::MockIpfsNode;
    let node = MockIpfsNode::start()?;
    let cid = node.add_file(br#"{"rate": "0.05", "valid": true}"#, &AddOptions::new())?;
    let gateway = GatewayClient::new(&node.client_options(), &node.gateway_url())?;
    let fetcher = OracleFetcher::new()
        .with_ipfs_gateway(gateway)
        .with_clock(clock());
    let rt = runtime()?;
    let reading = rt.block_on(fetcher.fetch(&request(
        OracleSource::Ipfs,
        &[("cid", &cid.to_string()), ("pointer", "/valid")],
    )))?;
    assert_eq!(reading.value, OracleValue::Bool(true));
    let missing = rt.block_on(fetcher.fetch(&request(
        OracleSource::Ipfs,
        &[("cid", "not-a-cid"), ("pointer", "/valid")],
    )));
    assert!(matches!(missing, Err(OracleFetchError::InvalidRequest(_))));
    Ok(())
}
