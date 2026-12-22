//! Interoperability with a Kinesis emulator (ignored by default).
//!
//! Set `LEGALIS_TEST_KINESIS_ADDR` to the `host:port` of a LocalStack
//! (`localstack/localstack`, `SERVICES=kinesis`) before
//! `cargo nextest run --run-ignored all`. The test creates a stream through
//! the emulator's own API (with this crate's HTTP client and signer), writes
//! with [`KinesisClient`], and reads the records back with `GetShardIterator`
//! / `GetRecords`.
//!
//! LocalStack accepts any credentials and does not verify signatures, so
//! this checks the wire format (target, JSON shapes, base64 data, partial
//! results) against an independent implementation, not the signature (the
//! signer has its own AWS test-suite vectors).
#![cfg(feature = "kinesis")]

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use legalis_net::HttpClientOptions;
use legalis_net::http::{HttpClient, Request};
use legalis_net::kinesis::{KinesisClient, KinesisRecord};
use legalis_net::sigv4::{Credentials, SigV4Signer};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REGION: &str = "us-east-1";

async fn call(
    http: &HttpClient,
    endpoint: &str,
    action: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let signer = Arc::new(SigV4Signer::new(
        Credentials::new("test", "test"),
        REGION,
        "kinesis",
    )?);
    let request = Request::post(&format!("{endpoint}/"))?
        .header("x-amz-target", &format!("Kinesis_20131202.{action}"))?
        .body(serde_json::to_vec(&body)?, "application/x-amz-json-1.1")?
        .signer(signer);
    let response = http.send(request).await?;
    if response.body().is_empty() {
        return Ok(serde_json::Value::Null);
    }
    Ok(serde_json::from_slice(response.body())?)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Kinesis emulator: set LEGALIS_TEST_KINESIS_ADDR"]
async fn records_round_trip_through_localstack() -> TestResult {
    let Some(addr) = std::env::var("LEGALIS_TEST_KINESIS_ADDR")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        eprintln!("LEGALIS_TEST_KINESIS_ADDR is not set; skipping");
        return Ok(());
    };
    let endpoint = format!("http://{addr}");
    let http = HttpClient::new(&HttpClientOptions::new().no_proxy())?;
    let stream = format!(
        "legalis-{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    call(
        &http,
        &endpoint,
        "CreateStream",
        serde_json::json!({ "StreamName": stream, "ShardCount": 1 }),
    )
    .await?;
    for _ in 0..100 {
        let description = call(
            &http,
            &endpoint,
            "DescribeStreamSummary",
            serde_json::json!({ "StreamName": stream }),
        )
        .await?;
        if description["StreamDescriptionSummary"]["StreamStatus"] == "ACTIVE" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let client = KinesisClient::builder(REGION, Credentials::new("test", "test"))
        .endpoint(&endpoint)
        .allow_plain_http(true)
        .http_client(http.clone())
        .build()?;
    let single = client
        .put_record(
            &stream,
            &KinesisRecord::new("one", b"\x00first\xff".to_vec()),
        )
        .await?;
    assert_eq!(single.shard_id(), "shardId-000000000000");
    let batch: Vec<KinesisRecord> = (0..20)
        .map(|i| KinesisRecord::new(format!("k{i}"), format!("record {i}").into_bytes()))
        .collect();
    let out = client.put_records(&stream, &batch).await?;
    assert!(out.is_complete(), "{out:?}");
    // Sequence numbers (decimal strings of up to 128 digits) increase
    // within the shard.
    let key = |s: &str| (s.len(), s.to_string());
    let mut last = key(single.sequence_number());
    for result in out.results() {
        let written = result.as_ref().map_err(|e| e.to_string())?;
        assert!(
            written
                .sequence_number()
                .bytes()
                .all(|b| b.is_ascii_digit())
        );
        let sequence = key(written.sequence_number());
        assert!(sequence > last);
        last = sequence;
    }
    let iterator = call(
        &http,
        &endpoint,
        "GetShardIterator",
        serde_json::json!({
            "StreamName": stream,
            "ShardId": "shardId-000000000000",
            "ShardIteratorType": "TRIM_HORIZON",
        }),
    )
    .await?;
    let records = call(
        &http,
        &endpoint,
        "GetRecords",
        serde_json::json!({ "ShardIterator": iterator["ShardIterator"], "Limit": 100 }),
    )
    .await?;
    let records = records["Records"].as_array().ok_or("no records")?;
    assert_eq!(records.len(), 21);
    let b64 = base64::engine::general_purpose::STANDARD;
    assert_eq!(
        b64.decode(records[0]["Data"].as_str().ok_or("no data")?)?,
        b"\x00first\xff"
    );
    assert_eq!(records[0]["PartitionKey"], "one");
    assert_eq!(records[5]["PartitionKey"], "k4");
    assert_eq!(
        b64.decode(records[20]["Data"].as_str().ok_or("no data")?)?,
        b"record 19"
    );
    call(
        &http,
        &endpoint,
        "DeleteStream",
        serde_json::json!({ "StreamName": stream }),
    )
    .await?;
    Ok(())
}
